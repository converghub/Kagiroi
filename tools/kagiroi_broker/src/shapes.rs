//! Exact command shapes of the contained classes and the route class
//! requirements, evaluated from `preexec.exact_command_shapes` and
//! `preexec.route_class_requirements`.

use crate::argv::Parsed;
use crate::envscan::{Env, qemu_policy_environment_block};
use crate::policy::{Matcher, Policy, PositionRule};
use crate::runtime::HostIdentity;

fn item(command: &[Vec<u8>], index: usize) -> &[u8] {
    command.get(index).map_or(&[], Vec::as_slice)
}

fn is_lower_hex(value: &[u8], length: usize) -> bool {
    value.len() == length
        && value
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
}

pub fn matcher_accepts(matcher: &Matcher, value: Option<&[u8]>) -> bool {
    let value = value.unwrap_or(&[]);
    match matcher.kind.as_str() {
        "literal" => matcher
            .value
            .as_ref()
            .is_some_and(|expected| expected.as_bytes() == value),
        "one_of" => matcher
            .values
            .as_ref()
            .is_some_and(|values| values.iter().any(|expected| expected.as_bytes() == value)),
        "any" => true,
        "absolute_path" => value.starts_with(b"/"),
        "hex64" => is_lower_hex(value, 64),
        "sha256_digest" => value
            .strip_prefix(b"sha256:")
            .is_some_and(|digest| is_lower_hex(digest, 64)),
        _ => false,
    }
}

fn matchers_accept(matchers: &[Matcher], command: &[Vec<u8>], offset: usize) -> bool {
    matchers.iter().enumerate().all(|(position, matcher)| {
        matcher_accepts(matcher, command.get(offset + position).map(Vec::as_slice))
    })
}

fn position_matches(rule: &PositionRule, command: &[Vec<u8>]) -> bool {
    let value = item(command, rule.index);
    rule.any_of
        .iter()
        .any(|expected| expected.as_bytes() == value)
}

/// Classification of a qemu-guest-contained command.
#[derive(Debug, PartialEq, Eq)]
pub struct QemuShape {
    pub rejection: Option<String>,
    /// The fixed workload the command selected, admitted or not.
    pub workload_kind: Option<String>,
}

pub fn classify_qemu(
    policy: &Policy,
    class: &str,
    parsed: &Parsed,
    scrubbed: &Env,
    host: &HostIdentity,
) -> QemuShape {
    let shapes = &policy.preexec.exact_command_shapes;
    let qemu = &shapes.qemu_guest_contained;
    let mut shape = QemuShape {
        rejection: None,
        workload_kind: None,
    };
    if class != qemu.class {
        return shape;
    }
    let reject = |mut shape: QemuShape, reason: &str| {
        shape.rejection = Some(reason.to_string());
        shape
    };
    if let Some(reason) = qemu_policy_environment_block(policy, scrubbed, None) {
        return reject(shape, &reason);
    }
    if host.system != qemu.requires_system {
        return reject(shape, &qemu.requires_system_reason);
    }
    if host.machine != qemu.requires_machine {
        return reject(shape, &qemu.requires_machine_reason);
    }
    let command = &parsed.command;
    let broker_options =
        parsed.any_option_present(policy, &shapes.broker_option_presence_forbidden);
    let fixed_timeout = policy.timeouts.fixed_guest_workload_exact_secs.to_string();
    for workload in &qemu.fixed_workloads {
        if !position_matches(&workload.selector, command) {
            continue;
        }
        shape.workload_kind = Some(workload.kind.clone());
        let exact = command.len() == workload.argv.len()
            && matchers_accept(&workload.argv, command, 0)
            && parsed.timeout_secs.as_deref() == Some(fixed_timeout.as_bytes())
            && !broker_options;
        if !exact {
            return reject(shape, &workload.blocking_reason);
        }
        return shape;
    }
    reject(shape, &qemu.other_command_reason)
}

/// Rejection reason of a command in one of the two VM classes, if any. Only
/// the boundary policy check runs in a VM.
pub fn classify_containerization(
    policy: &Policy,
    class: &str,
    parsed: &Parsed,
    redaction_applied: bool,
) -> Option<String> {
    let shapes = &policy.preexec.exact_command_shapes;
    let spec = &shapes.containerization_lifecycle;
    if class == "containerization-guest-contained" {
        return Some(spec.guest_contained_reason.clone());
    }
    if class != spec.class
        || crate::containerization_projection::boundary_request::requested(
            parsed,
            class,
            redaction_applied,
        )
    {
        return None;
    }
    if parsed.command.len() != spec.argv.len() || !matchers_accept(&spec.argv, &parsed.command, 0) {
        return Some(spec.shape_reason.clone());
    }
    if parsed.any_option_present(policy, &shapes.broker_option_presence_forbidden)
        || redaction_applied
    {
        return Some(spec.broker_option_reason.clone());
    }
    None
}

/// The first route class requirement the command violates, if any.
pub fn route_class_violation<'a>(
    policy: &'a Policy,
    class: &str,
    command: &[Vec<u8>],
) -> Option<&'a str> {
    policy
        .preexec
        .route_class_requirements
        .iter()
        .find(|requirement| {
            requirement
                .positions
                .iter()
                .all(|rule| position_matches(rule, command))
                && class != requirement.required_class
        })
        .map(|requirement| requirement.blocking_reason.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::argv::parse;
    use crate::policy::testing::checkout_policy;

    fn args(items: &[&str]) -> Vec<Vec<u8>> {
        items.iter().map(|item| item.as_bytes().to_vec()).collect()
    }

    fn mac_arm64() -> HostIdentity {
        HostIdentity {
            system: "Darwin".to_string(),
            machine: "arm64".to_string(),
        }
    }

    const SHA: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn qemu(policy: &Policy, items: &[&str], host: &HostIdentity) -> QemuShape {
        let parsed = parse(policy, &args(items)).unwrap();
        classify_qemu(policy, "qemu-guest-contained", &parsed, &Vec::new(), host)
    }

    #[test]
    fn qemu_fixed_workloads() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        let hex = "a".repeat(64);
        let mac = [
            "--timeout-secs",
            "900",
            "--",
            "out/cargo/release/xtask",
            "--arch",
            "aarch64",
            "dawn-virgl-shared",
            "capture",
            "--workload-root",
            "/w",
            "--manifest-sha256",
            hex.as_str(),
            "--evidence-root",
            "/e",
        ];
        let shape = qemu(policy, &mac, &mac_arm64());
        assert_eq!(shape.rejection, None);
        assert_eq!(shape.workload_kind.as_deref(), Some("mac_graphics"));
        let mut wrong_timeout = mac.to_vec();
        wrong_timeout[1] = "901";
        assert_eq!(
            qemu(policy, &wrong_timeout, &mac_arm64())
                .rejection
                .as_deref(),
            Some("mac_graphics_exact_command_shape_invalid")
        );
        let mut display = vec!["--display", "1"];
        display.extend_from_slice(&mac);
        assert_eq!(
            qemu(policy, &display, &mac_arm64()).rejection.as_deref(),
            Some("mac_graphics_exact_command_shape_invalid")
        );
        assert_eq!(
            qemu(policy, &["--", "python3", "x"], &mac_arm64())
                .rejection
                .as_deref(),
            Some("qemu_guest_contained_command_prefix_invalid")
        );
        let intel = HostIdentity {
            system: "Darwin".to_string(),
            machine: "x86_64".to_string(),
        };
        assert_eq!(
            qemu(policy, &mac, &intel).rejection.as_deref(),
            Some("qemu_guest_contained_requires_macos_arm64")
        );
    }

    #[test]
    fn only_the_boundary_check_has_a_vm_command() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        let classify = |class: &str, items: &[&str]| {
            let parsed = parse(policy, &args(items)).unwrap();
            classify_containerization(policy, class, &parsed, false)
        };
        let shape = "containerization_lifecycle_command_shape_invalid";
        let command = [
            "--",
            "bash",
            "scripts/tests/kagiroi_mac_vz_containerization_controller_test.sh",
            "--boundary-policy-capture",
            "/r",
            SHA,
            "/boot",
            SHA,
            "/builder",
            SHA,
            "/workload",
            SHA,
            "/e",
        ];
        assert_eq!(classify("descendant-contained", &command), None);
        assert_eq!(classify("authority-free-local-diagnostic", &command), None);
        assert_eq!(
            classify("containerization-guest-contained", &command).as_deref(),
            Some("containerization_guest_contained_command_shape_invalid")
        );
        let mut with_display = vec!["--display", "1"];
        with_display.extend_from_slice(&command);
        assert_eq!(
            classify("descendant-contained", &with_display).as_deref(),
            Some("containerization_lifecycle_broker_option_forbidden")
        );
        assert_eq!(
            classify("descendant-contained", &["--", "python3", "x"]).as_deref(),
            Some(shape)
        );
        let mut other_flag = command;
        other_flag[3] = "--vm-lifecycle";
        assert_eq!(
            classify("descendant-contained", &other_flag).as_deref(),
            Some(shape)
        );
        assert_eq!(
            classify("descendant-contained", &command[..12]).as_deref(),
            Some(shape)
        );
    }

    #[test]
    fn route_class_requirements() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        let command = args(&["x", "--arch", "aarch64", "dawn-virgl-shared", "capture"]);
        for class in [
            "authority-free-local-diagnostic",
            "descendant-contained",
            "containerization-guest-contained",
        ] {
            assert_eq!(
                route_class_violation(policy, class, &command),
                Some("mac_graphics_requires_qemu_guest_contained"),
                "{class}"
            );
        }
        assert_eq!(
            route_class_violation(policy, "qemu-guest-contained", &command),
            None
        );
        let boundary_policy = args(&[
            "bash",
            "scripts/tests/kagiroi_mac_vz_containerization_controller_test.sh",
            "--boundary-policy-capture",
        ]);
        assert_eq!(
            route_class_violation(policy, "qemu-guest-contained", &boundary_policy),
            Some("vm_capture_requires_descendant_contained")
        );
    }
}
