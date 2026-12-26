//! Early environment stage, in bash order: the qemu-guest-contained early
//! environment check, RemoteOps authority capture, the ambient secret scrub
//! and the caller-named authority descriptor revocation.
//!
//! bash cannot unset an environment name that is not a shell identifier, so it
//! removes secret-named ones by re-executing itself once before the RemoteOps
//! capture (`preexec.early_environment.ambient_secret_reexec`).  The binary
//! removes them in process here, which yields the same scrubbed environment
//! and the same presence fact.
//!
//! Only presence is kept.  Neither names nor values of revoked or scrubbed
//! variables enter a record of the binary.  A refusal shows the names, never
//! the values, on stderr (`explain`).

use crate::glob;
use crate::policy::{AuthorityFd, Policy};

/// Environment as raw bytes, in process order.
pub type Env = Vec<(Vec<u8>, Vec<u8>)>;

pub fn lookup<'a>(env: &'a Env, name: &str) -> Option<&'a [u8]> {
    env.iter()
        .find(|(key, _)| key.as_slice() == name.as_bytes())
        .map(|(_, value)| value.as_slice())
}

pub fn contains_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Mirrors the argv pre-scan of the bash broker: true when the value that
/// follows an `--execution-class` before the first `--` names the
/// qemu-guest-contained class.
pub fn qemu_early_class_requested(policy: &Policy, args: &[Vec<u8>]) -> bool {
    let scan = &policy.preexec.early_environment.qemu_guest_class_scan;
    let option = policy.execution_classes.option.as_bytes();
    let mut expect_value = false;
    let mut requested = false;
    for arg in args {
        if expect_value {
            requested |= arg.as_slice() == scan.class.as_bytes();
            expect_value = false;
            continue;
        }
        if arg.as_slice() == option {
            expect_value = true;
        } else if arg.as_slice() == scan.stops_at.as_bytes() {
            break;
        }
    }
    requested
}

/// Policy-forbidden QEMU/loader environment, checked on `env`.  `initials`
/// restricts the names to the ones bash enumerates at this stage.
pub fn qemu_policy_environment_block(
    policy: &Policy,
    env: &Env,
    initials: Option<&str>,
) -> Option<String> {
    let accel = &policy.preexec.early_environment.qemu_accel;
    if let Some(value) = lookup(env, &accel.env)
        && value != accel.required_value.as_bytes()
    {
        return Some(accel.blocking_reason.clone());
    }
    let patterns = &policy
        .environment
        .qemu_guest_contained_forbidden_env_patterns;
    let forbidden = env.iter().any(|(name, _)| {
        name.as_slice() != accel.env.as_bytes()
            && initials.is_none_or(|initials| {
                name.first()
                    .is_some_and(|first| initials.as_bytes().contains(first))
            })
            && glob::matches_any(patterns, name, false)
    });
    forbidden.then(|| {
        policy
            .environment
            .qemu_guest_contained_forbidden_env
            .blocking_reason
            .clone()
    })
}

/// Presence facts of the authority capture and secret scrub.
pub struct EnvFacts {
    pub remote_ops_input_present: bool,
    pub ambient_secret_present: bool,
    pub authority_fd_reference: Option<Vec<u8>>,
    /// The environment after revocation and scrubbing; the only environment
    /// any later stage (or the check-instructions delegate) observes.
    pub scrubbed: Env,
}

pub fn is_secret_name(policy: &Policy, name: &[u8]) -> bool {
    policy
        .environment
        .ambient_secret_name_patterns
        .iter()
        .any(|pattern| contains_ignore_ascii_case(name, pattern.as_bytes()))
}

/// RemoteOps authority capture followed by the ambient secret scrub.  Every
/// environment name is matched (`environment.ambient_secret_match_scope`),
/// including names that are not shell identifiers, as bash does after its
/// unsettable-name re-exec.
pub fn capture_and_scrub(policy: &Policy, env: &Env) -> EnvFacts {
    let revoked = &policy
        .secret_posture
        .remote_ops_inputs_revoked_before_first_helper;
    let is_revoked = |name: &[u8]| revoked.iter().any(|item| item.as_bytes() == name);
    let exempt = &policy
        .environment
        .ambient_secret_scrub_exempt_internal_names;
    let fd_env = &policy.preexec.early_environment.authority_fd.env;
    let mut facts = EnvFacts {
        remote_ops_input_present: env.iter().any(|(name, _)| is_revoked(name)),
        ambient_secret_present: false,
        authority_fd_reference: lookup(env, fd_env).map(<[u8]>::to_vec),
        scrubbed: Vec::new(),
    };
    for (name, value) in env {
        if is_revoked(name) || exempt.iter().any(|item| item.as_bytes() == name.as_slice()) {
            continue;
        }
        if is_secret_name(policy, name) {
            facts.ambient_secret_present = true;
            continue;
        }
        facts.scrubbed.push((name.clone(), value.clone()));
    }
    facts
}

/// Disposition of a caller-named authority descriptor.
#[derive(Debug, PartialEq, Eq)]
pub enum FdAction {
    None,
    /// The descriptor is stdin, stdout or stderr: close it and reject on the
    /// named stream.
    StdioRejection {
        fd: i32,
        stream: String,
    },
    /// Close the descriptor when it is open.
    CloseIfOpen(i32),
}

pub fn authority_fd_action(spec: &AuthorityFd, reference: Option<&[u8]>) -> FdAction {
    let Some(mut candidate) = reference else {
        return FdAction::None;
    };
    if let Some(rest) = candidate.strip_prefix(b"+") {
        candidate = rest;
    }
    while candidate.len() > 1 && candidate[0] == b'0' {
        candidate = &candidate[1..];
    }
    if candidate.is_empty()
        || candidate.len() > spec.max_digits
        || !candidate.iter().all(u8::is_ascii_digit)
    {
        return FdAction::None;
    }
    let value = candidate
        .iter()
        .fold(0u64, |total, digit| total * 10 + u64::from(digit - b'0'));
    if let Some(stream) = usize::try_from(value)
        .ok()
        .and_then(|index| spec.stdio_rejection_streams.get(index))
    {
        return FdAction::StdioRejection {
            fd: value as i32,
            stream: stream.clone(),
        };
    }
    if value <= spec.max_value
        && value != spec.preserved_fd
        && let Ok(fd) = i32::try_from(value)
    {
        return FdAction::CloseIfOpen(fd);
    }
    FdAction::None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::testing::checkout_policy;

    fn env(items: &[(&str, &str)]) -> Env {
        items
            .iter()
            .map(|(name, value)| (name.as_bytes().to_vec(), value.as_bytes().to_vec()))
            .collect()
    }

    fn args(items: &[&str]) -> Vec<Vec<u8>> {
        items.iter().map(|item| item.as_bytes().to_vec()).collect()
    }

    #[test]
    fn early_class_scan_matches_bash_prescan() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        assert!(qemu_early_class_requested(
            policy,
            &args(&["--scope", "x", "--execution-class", "qemu-guest-contained"])
        ));
        assert!(!qemu_early_class_requested(
            policy,
            &args(&["--", "--execution-class", "qemu-guest-contained"])
        ));
        assert!(qemu_early_class_requested(
            policy,
            &args(&["--scope", "--execution-class", "qemu-guest-contained", "--"])
        ));
        assert!(!qemu_early_class_requested(
            policy,
            &args(&["--execution-class", "--", "qemu-guest-contained"])
        ));
    }

    #[test]
    fn qemu_environment_block_reasons() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        assert_eq!(
            qemu_policy_environment_block(policy, &env(&[("KAGIROI_QEMU_ACCEL", "tcg")]), None)
                .as_deref(),
            Some("qemu_guest_contained_non_hvf_accel_forbidden")
        );
        assert_eq!(
            qemu_policy_environment_block(policy, &env(&[("KAGIROI_QEMU_ACCEL", "hvf")]), None),
            None
        );
        assert_eq!(
            qemu_policy_environment_block(policy, &env(&[("QEMU_AUDIO_DRV", "none")]), None)
                .as_deref(),
            Some("qemu_guest_contained_policy_environment_forbidden")
        );
        assert_eq!(
            qemu_policy_environment_block(policy, &env(&[("PATH", "/usr/bin")]), None),
            None
        );
    }

    #[test]
    fn scrub_detects_secret_names_case_insensitively_and_revokes_remote_ops() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        let facts = capture_and_scrub(
            policy,
            &env(&[
                ("PATH", "/usr/bin"),
                ("conformance_db_password", "x"),
                ("KAGIROI_REMOTE_OPS_TOKEN_FILE", "/tmp/t"),
                ("remote_ops_token_file_reference", "y"),
            ]),
        );
        assert!(facts.ambient_secret_present);
        assert!(facts.remote_ops_input_present);
        assert_eq!(facts.scrubbed, env(&[("PATH", "/usr/bin")]));
        let digit_led = capture_and_scrub(policy, &env(&[("1API_TOKEN", "x")]));
        assert!(digit_led.ambient_secret_present);
    }

    /// Pairing row `assert_secret_prefix_collision_rejected`: only the exact
    /// bytes of an exempt internal name are exempt. A case variant, a prefix
    /// or suffix collision, or an unrelated secret that shares the exempt
    /// prefix is an ambient secret and is scrubbed.
    #[test]
    fn exempt_internal_names_match_exactly_never_by_case_or_prefix() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        let exempt = &policy
            .environment
            .ambient_secret_scrub_exempt_internal_names;
        assert!(!exempt.is_empty());
        for name in exempt {
            assert!(is_secret_name(policy, name.as_bytes()), "{name}");
            let facts =
                capture_and_scrub(policy, &env(&[("PATH", "/usr/bin"), (name.as_str(), "x")]));
            assert!(!facts.ambient_secret_present, "exact exempt {name}");
            assert_eq!(facts.scrubbed, env(&[("PATH", "/usr/bin")]), "{name}");
        }
        let mut variants = vec![
            "REMOTE_OPS_SECRET".to_string(),
            "AmBiEnT_SeCrEt_ToKeN".to_string(),
        ];
        for name in exempt {
            variants.push(name.to_ascii_uppercase());
            variants.push(format!("{name}_"));
            variants.push(format!("x{name}"));
            variants.push(name[..name.len() - 1].to_string());
        }
        for name in &variants {
            if exempt.iter().any(|item| item == name) || !is_secret_name(policy, name.as_bytes()) {
                continue;
            }
            let facts = capture_and_scrub(
                policy,
                &env(&[("PATH", "/usr/bin"), (name.as_str(), "do-not-persist")]),
            );
            assert!(facts.ambient_secret_present, "variant {name} was exempted");
            assert_eq!(facts.scrubbed, env(&[("PATH", "/usr/bin")]), "{name}");
        }
        assert!(
            variants.len() > 2 * exempt.len(),
            "the variant corpus is not empty"
        );
    }

    #[test]
    fn scrub_removes_secret_names_that_are_not_identifiers() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        for name in [
            "1API_TOKEN",
            ".DOT_PASSWORD",
            "MY-PRIVATE_KEY",
            "A B_credential",
            "9Q_Secret",
        ] {
            let facts = capture_and_scrub(
                policy,
                &env(&[("PATH", "/usr/bin"), (name, "x"), ("9PLAIN", "keep")]),
            );
            assert!(facts.ambient_secret_present, "{name}");
            assert!(!facts.remote_ops_input_present, "{name}");
            assert_eq!(
                facts.scrubbed,
                env(&[("PATH", "/usr/bin"), ("9PLAIN", "keep")]),
                "{name}"
            );
        }
        let plain = capture_and_scrub(policy, &env(&[("MY-VAR", "keep"), ("1PLAIN", "keep")]));
        assert!(!plain.ambient_secret_present);
        assert_eq!(
            plain.scrubbed,
            env(&[("MY-VAR", "keep"), ("1PLAIN", "keep")])
        );
    }

    #[test]
    fn authority_fd_normalization() {
        let loaded = checkout_policy();
        let spec = &loaded.policy.preexec.early_environment.authority_fd;
        assert_eq!(authority_fd_action(spec, None), FdAction::None);
        assert_eq!(
            authority_fd_action(spec, Some(b"+002")),
            FdAction::StdioRejection {
                fd: 2,
                stream: "stdout".to_string()
            }
        );
        assert_eq!(
            authority_fd_action(spec, Some(b"1")),
            FdAction::StdioRejection {
                fd: 1,
                stream: "stderr".to_string()
            }
        );
        assert_eq!(authority_fd_action(spec, Some(b"7")), FdAction::None);
        assert_eq!(
            authority_fd_action(spec, Some(b"0009")),
            FdAction::CloseIfOpen(9)
        );
        assert_eq!(
            authority_fd_action(spec, Some(b"12345678901")),
            FdAction::None
        );
        assert_eq!(authority_fd_action(spec, Some(b"3x")), FdAction::None);
        assert_eq!(
            authority_fd_action(spec, Some(b"2147483648")),
            FdAction::None
        );
    }
}
