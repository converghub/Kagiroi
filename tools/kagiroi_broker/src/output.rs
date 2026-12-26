//! Output records: the bash-identical `BuildFlightBrokerPreExecRejectionV1`
//! line, the usage text, and the binary's own typed block.

use crate::policy::{LoadedPolicy, POLICY_RELATIVE_PATH, POLICY_SCHEMA_RELATIVE_PATH, Policy};
use serde_json::{Value, json};

/// Schema of the typed block the binary emits when it stops on its own
/// (policy unavailable / invalid / root mismatch, a deferred stage or lane).
pub const TYPED_BLOCK_SCHEMA: &str = "kagiroi.build_broker.rust_typed_block.v1";
pub const TYPED_BLOCK_CONTRACT: &str = "KagiroiBrokerTypedBlockV1";
pub const IMPLEMENTATION: &str = "kagiroi-broker";
pub const PHASE: &str = "phase2b1_flight_parity";
/// Exit code of a typed block that is emitted without a loaded policy.
pub const POLICY_BLOCK_EXIT_CODE: i32 = 78;
pub const POLICY_UNAVAILABLE: &str = "broker_policy_unavailable";
pub const POLICY_INVALID: &str = "broker_policy_invalid";
pub const POLICY_ROOT_MISMATCH: &str = "broker_policy_root_mismatch";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// What the process does last.
#[derive(Debug)]
pub enum Outcome {
    /// Write `bytes` to `stream`, after closing `close_fd` when set, then exit.
    Write {
        stream: Stream,
        bytes: Vec<u8>,
        exit_code: i32,
        close_fd: Option<i32>,
    },
    /// A finished flight: stdout and stderr records, then exit.
    Finished {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        exit_code: i32,
    },
}

/// One `printf`-identical pre-exec rejection line.
pub fn rejection_line(policy: &Policy, reason: &str, class: &str) -> Vec<u8> {
    let record = &policy.preexec.rejection_record;
    let mut text = String::from("{");
    for (position, (key, value)) in record.fields.iter().enumerate() {
        if position > 0 {
            text.push(',');
        }
        let value = match value {
            Value::String(slot) if slot == "{blocking_reason}" => Value::String(reason.to_string()),
            Value::String(slot) if slot == "{execution_class}" => Value::String(class.to_string()),
            other => other.clone(),
        };
        text.push_str(&Value::String(key.clone()).to_string());
        text.push(':');
        text.push_str(&value.to_string());
    }
    text.push_str("}\n");
    text.into_bytes()
}

pub fn rejection(policy: &Policy, reason: &str, class: &str, stream: Stream) -> Outcome {
    Outcome::Write {
        stream,
        bytes: rejection_line(policy, reason, class),
        exit_code: policy.preexec.rejection_record.exit_code,
        close_fd: None,
    }
}

pub fn usage_text(policy: &Policy) -> Vec<u8> {
    let mut text = Vec::new();
    for line in &policy.preexec.argv.usage_lines {
        text.extend_from_slice(line.as_bytes());
        text.push(b'\n');
    }
    text
}

fn policy_binding(loaded: Option<&LoadedPolicy>, invalid_sha256: Option<&str>) -> Value {
    json!({
        "path": POLICY_RELATIVE_PATH,
        "schema_path": POLICY_SCHEMA_RELATIVE_PATH,
        "sha256": loaded.map(|loaded| loaded.sha256.as_str()).or(invalid_sha256),
        "schema_sha256": loaded.map(|loaded| loaded.schema_sha256.as_str()),
        "schema_valid": loaded.is_some(),
    })
}

/// Parameters of a typed block.
pub struct TypedBlock<'a> {
    pub blocking_reason: &'a str,
    pub exit_code: i32,
    pub stage: &'a str,
    pub mode: &'a str,
    pub execution_class: &'a str,
    pub helper_started: bool,
    pub detail: Value,
}

pub fn typed_block(
    block: TypedBlock<'_>,
    loaded: Option<&LoadedPolicy>,
    invalid_sha256: Option<&str>,
) -> Outcome {
    let deferred: Vec<&str> = loaded
        .map(|loaded| {
            loaded
                .policy
                .preexec
                .binary_boundary
                .deferred_stages
                .iter()
                .map(String::as_str)
                .collect()
        })
        .unwrap_or_default();
    let value = json!({
        "schema": TYPED_BLOCK_SCHEMA,
        "contract": TYPED_BLOCK_CONTRACT,
        "implementation": IMPLEMENTATION,
        "phase": PHASE,
        "role": "diagnostic_fallback",
        "status": "awaiting_review",
        "blocked": true,
        "blocking_reason": block.blocking_reason,
        "exit_code": block.exit_code,
        "stage": block.stage,
        "mode": block.mode,
        "execution_class": block.execution_class,
        "child_started": false,
        "singleflight_guard_acquired": false,
        "evidence_written": false,
        "helper_started": block.helper_started,
        "complete": true,
        "acceptance_eligible": false,
        "release_proof": false,
        "direct_merge": false,
        "policy": policy_binding(loaded, invalid_sha256),
        "deferred_stages": deferred,
        "detail": block.detail,
    });
    let mut bytes = value.to_string().into_bytes();
    bytes.push(b'\n');
    Outcome::Write {
        stream: Stream::Stdout,
        bytes,
        exit_code: block.exit_code,
        close_fd: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::testing::checkout_policy;

    #[test]
    fn rejection_line_is_byte_identical_to_bash_printf() {
        let loaded = checkout_policy();
        let line = rejection_line(
            &loaded.policy,
            "native_execution_domain_required_for_governed_execution",
            "authority-free-local-diagnostic",
        );
        assert_eq!(
            String::from_utf8(line).unwrap(),
            concat!(
                "{\"schema\":\"kagiroi.build_flight_broker.preexec_rejection.v1\",",
                "\"contract\":\"BuildFlightBrokerPreExecRejectionV1\",\"role\":\"preexec_rejected\",",
                "\"status\":\"awaiting_review\",\"blocked\":true,",
                "\"blocking_reason\":\"native_execution_domain_required_for_governed_execution\",",
                "\"exit_code\":78,\"execution_class\":\"authority-free-local-diagnostic\",",
                "\"child_started\":false,\"helper_started\":false,\"complete\":true,",
                "\"acceptance_eligible\":false,\"release_proof\":false}\n"
            )
        );
    }

    #[test]
    fn usage_starts_with_the_bash_usage_line() {
        let loaded = checkout_policy();
        let text = String::from_utf8(usage_text(&loaded.policy)).unwrap();
        assert!(text.starts_with("usage: out/broker/bin/kagiroi-broker --scope <name>"));
        assert!(text.ends_with("owner takes the repo-global singleflight guard.\n"));
    }
}
