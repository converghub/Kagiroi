//! The build-artifact policy of a verification `cargo check|test` (#195).
//!
//! A gate verifies a candidate; nobody debugs its build afterwards. Its
//! child keeps every code-generation, debug-assertion and overflow-check
//! setting of the profile Cargo selects, and drops only what no gate reads:
//! incremental session state and debug info. One definition serves the host
//! bounded gate (xtask `gate_plan`) and the isolated Seatbelt lane
//! ([`crate::isolated::GateLane`]), so both children get the same effective
//! profile settings for the same gate argv.
//!
//! The policy covers only the profile Cargo selects by default for the
//! subcommand (`check` → `dev`, `test` → `test`). An explicit profile choice
//! (`--release`, `-r`, `--profile`) or a `--config` override is left exactly
//! as given, so a path that asks for another profile or for debug info keeps
//! it. Arguments after `--` belong to the test binary and are not read.
//!
//! The settings are environment variables of the child only: they are a
//! function of the gate argv and of this policy version, both recorded with
//! the gate, never of the parent's ambient environment.
use serde_json::{Value, json};

/// The policy identity recorded with every gate it applies to.
pub const POLICY: &str = "kagiroi.cargo_verification_artifacts.v1";

const DEV: [(&str, &str); 3] = [
    ("CARGO_INCREMENTAL", "0"),
    ("CARGO_PROFILE_DEV_DEBUG", "0"),
    ("CARGO_PROFILE_DEV_SPLIT_DEBUGINFO", "off"),
];
const TEST: [(&str, &str); 3] = [
    ("CARGO_INCREMENTAL", "0"),
    ("CARGO_PROFILE_TEST_DEBUG", "0"),
    ("CARGO_PROFILE_TEST_SPLIT_DEBUGINFO", "off"),
];

/// What the policy decided for one cargo argv.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    /// The default profile the settings apply to (`dev` or `test`), or
    /// `None` when nothing is applied.
    pub profile: Option<&'static str>,
    /// Why: `default_profile`, `explicit_profile_selection` or
    /// `subcommand_not_covered`.
    pub reason: &'static str,
    /// The child environment entries, in a fixed order.
    pub env: &'static [(&'static str, &'static str)],
}

impl Decision {
    /// The decision as recorded with a gate.
    pub fn record(&self) -> Value {
        json!({
            "policy": POLICY,
            "profile": self.profile,
            "reason": self.reason,
            "env": self.env.iter().map(|(key, value)| json!([key, value])).collect::<Vec<_>>(),
        })
    }
}

fn selects_profile(arg: &str) -> bool {
    matches!(arg, "--release" | "-r" | "--profile" | "--config")
        || arg.starts_with("--profile=")
        || arg.starts_with("--config=")
}

/// The decision for a cargo argv without the leading `cargo`
/// (`["check", "--workspace", ...]`).
pub fn for_cargo_args<S: AsRef<str>>(args: &[S]) -> Decision {
    let cargo_args = args
        .iter()
        .map(AsRef::as_ref)
        .take_while(|arg| *arg != "--");
    let mut cargo_args = cargo_args.peekable();
    let (profile, env): (&'static str, &'static [(&str, &str)]) = match cargo_args.next() {
        Some("check") => ("dev", &DEV),
        Some("test") => ("test", &TEST),
        _ => {
            return Decision {
                profile: None,
                reason: "subcommand_not_covered",
                env: &[],
            };
        }
    };
    if cargo_args.any(selects_profile) {
        return Decision {
            profile: None,
            reason: "explicit_profile_selection",
            env: &[],
        };
    }
    Decision {
        profile: Some(profile),
        reason: "default_profile",
        env,
    }
}

/// The policy as a lane records it: what each covered subcommand gets.
pub fn summary() -> Value {
    json!({
        "policy": POLICY,
        "check": for_cargo_args(&["check"]).record(),
        "test": for_cargo_args(&["test"]).record(),
        "explicit_profile_selection": "unchanged",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_explicit_profile_or_config_is_left_as_given() {
        for args in [
            &["check", "--release"][..],
            &["check", "-r"],
            &["test", "--profile", "dev-fast"],
            &["test", "--profile=release"],
            &["check", "--config", "profile.dev.debug=2"],
            &["check", "--config=profile.dev.debug=2"],
        ] {
            let decision = for_cargo_args(args);
            assert_eq!(decision.reason, "explicit_profile_selection", "{args:?}");
            assert!(decision.env.is_empty() && decision.profile.is_none());
        }
    }
}
