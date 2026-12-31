//! One ordered list for the full build-orchestration gate and its individual
//! test suites. Only reviewed paths can become a host gate, never user input.
use serde_json::Value;

pub const DEV_COMMANDS: &str = "scripts/tests/kagiroi_development_commands_test.py";
pub const DAWN_CALLBACK: &str = "scripts/tests/kagiroi_dawn_callback_test.py";
pub const DAWN_SECURITY_KEY: &str = "scripts/tests/test_kagiroi_dawn_security_key.py";
pub const HOSTSLOT: &str = "scripts/tests/test_kagiroi_hostslot_adapter.py";
pub const RUNBOOK_COMMANDS: &str = "scripts/tests/test_kagiroi_runbook_command_scan.py";

const LAB_INFER: &str = "tools/kagiroi_resident_client/tests/lab_infer_test.py";
const LAB_CODEC: &str = "tools/kagiroi_resident_client/tests/lab_codec_test.py";
const LAB_CHECKS: &str = "tools/kagiroi_resident_client/tests/lab_checks_test.py";
const LAB_PACK: &str = "tools/kagiroi_resident_client/tests/lab_pack_test.py";
const LAB_SESSION: &str = "tools/kagiroi_resident_client/tests/lab_session_test.py";
const GUEST_LAB: &str = "tools/kagiroi_resident_client/tests/guest_lab_test.py";

#[derive(Clone, Copy)]
pub enum Runner {
    System,
    Python3,
    SystemUnittest,
    Python3Unittest,
}

use Runner::*;

pub const BROKER_INSTALL: (&str, Runner) = (
    "scripts/tests/kagiroi_broker_install_test.py",
    SystemUnittest,
);

// Keep the original interpreter and runner when selecting a single script.
pub const SUITES: &[(&str, Runner)] = &[
    (
        "scripts/tests/test_kagiroi_self_host_source_selection.py",
        Python3,
    ),
    ("scripts/tests/test_kagiroi_self_host_link.py", Python3),
    ("scripts/tests/test_kagiroi_distribution_inputs.py", Python3),
    (
        "scripts/tests/kagiroi_check_identity_test.py",
        Python3Unittest,
    ),
    (
        "scripts/tests/kagiroi_source_attribution_test.py",
        Python3Unittest,
    ),
    ("scripts/tests/test_kagiroi_cpp_notes.py", Python3),
    ("scripts/tests/test_kagiroi_s3_swap.py", Python3),
    ("scripts/tests/test_kagiroi_update.py", System),
    ("scripts/tests/test_kagiroi_assemblium.py", Python3),
    ("scripts/tests/test_kagiroi_shelf_trial.py", Python3),
    ("scripts/tests/test_kagiroi_kernel_ledger.py", System),
    (RUNBOOK_COMMANDS, System),
    ("apps/live_swap/test_swapd.py", Python3),
    ("apps/abi_resolver/abi_resolver_test.py", Python3Unittest),
    BROKER_INSTALL,
    ("scripts/tests/kagiroi_storage_lifecycle_test.py", System),
    ("scripts/tests/kagiroi_fixed_task_storage_test.py", System),
    ("scripts/tests/kagiroi_codex_consult_test.py", System),
    (HOSTSLOT, System),
    ("scripts/tests/kagiroi_host_ram_release_test.py", System),
    ("scripts/tests/test_kagiroi_self_host_boot_image.py", System),
    (
        "scripts/tests/test_kagiroi_self_host_linux_compat.py",
        System,
    ),
    ("scripts/tests/host_bootstrap_contract_test.py", Python3),
    ("tools/external_ai_probe/tests/probe_server_test.py", System),
    ("tools/guest_view/test_export.py", Python3),
    ("tools/guest_view/test_guest_mcp.py", Python3),
    ("tools/guest_view/test_observer.py", Python3),
    (
        "tools/kagiroi_resident_client/tests/hermes_shape_test.py",
        System,
    ),
    (
        "tools/kagiroi_resident_client/tests/local_ai_setup_test.py",
        System,
    ),
    (
        "tools/kagiroi_resident_client/tests/resident_client_test.py",
        System,
    ),
    (
        "tools/kagiroi_resident_client/tests/guest_learning_test.py",
        Python3,
    ),
    (
        "tools/kagiroi_resident_client/tests/guest_team_test.py",
        Python3,
    ),
    (LAB_INFER, Python3),
    (LAB_CODEC, Python3Unittest),
    (LAB_CHECKS, Python3Unittest),
    (LAB_PACK, Python3Unittest),
    (LAB_SESSION, Python3Unittest),
    (GUEST_LAB, Python3Unittest),
    ("tools/kagiroi_resident_client/tests/team_test.py", System),
    (
        "tools/kagiroi_resident_client/tests/team_model_test.py",
        System,
    ),
    ("tools/kagiroi_resident_relay/tests/relay_test.py", Python3),
    ("scripts/tests/kagiroi_debian_browser_test.py", System),
    ("scripts/tests/kagiroi_gsettings_test.py", System),
    ("scripts/test_dawn_archive.py", System),
    ("scripts/tests/test_kagiroi_x64_guest.py", Python3Unittest),
    ("scripts/tests/test_kagiroi_windows_guest.py", System),
    ("scripts/tests/test_kagiroi_wine_arm64.py", System),
    ("scripts/tests/test_kagiroi_windows_chrome.py", System),
    ("scripts/tests/test_kagiroi_windows_web_tool.py", System),
    ("scripts/tests/test_kagiroi_windows_chrome_bench.py", System),
    ("scripts/tests/test_kagiroi_wsk.py", System),
    ("scripts/tests/test_dawn_guest_snapshot.py", System),
    ("scripts/tests/test_dawn_hello_live.py", System),
    ("scripts/tests/test_dawn_hello_tool.py", System),
    ("scripts/tests/test_dawn_hello_output.py", System),
    ("scripts/tests/test_dawn_owner_file.py", System),
    ("scripts/tests/kagiroi_ime_mozc_test.py", System),
    (DAWN_CALLBACK, SystemUnittest),
    (DAWN_SECURITY_KEY, SystemUnittest),
    (
        "scripts/tests/test_kagiroi_self_host_codegen.py",
        Python3Unittest,
    ),
    (DEV_COMMANDS, SystemUnittest),
    (
        "scripts/tests/kagiroi_native_provider_fixed_driver_test.py",
        SystemUnittest,
    ),
];

fn name(path: &'static str) -> Option<&'static str> {
    path.rsplit('/').next()?.strip_suffix(".py")
}

pub fn id(script: &str) -> Option<&'static str> {
    let &(path, _) = SUITES.iter().find(|(path, _)| *path == script)?;
    name(path)
}

pub fn suite(id: &str) -> Option<(&'static str, Runner)> {
    SUITES
        .iter()
        .copied()
        .find(|&(path, _)| name(path) == Some(id))
}

pub fn script(id: &str) -> Option<&'static str> {
    suite(id).map(|(path, _)| path)
}

pub fn command_id(command: &str) -> Option<&'static str> {
    let (prefix, rest) = command.split_once(" --gate-id ")?;
    if prefix != "cargo run --package xtask -- autogenesis host-gate" {
        return None;
    }
    let (gate, _) = rest.split_once(" --artifact-dir ")?;
    name(script(gate)?)
}

/// Resolve every reader or keep the full bundle. Planning and development
/// sampling must agree even when a shared input has more than two readers.
pub fn consumers(path: &str) -> Option<Vec<&'static str>> {
    let group = |paths: &[&str]| {
        paths
            .iter()
            .map(|path| id(path))
            .collect::<Option<Vec<_>>>()
            .filter(|ids| !ids.is_empty())
    };
    let pair = |a: &str, b: &str| group(&[a, b]);
    let suite = match path {
        "scripts/kagiroi_fixed_task_storage.py"
        | "scripts/kagiroi_task_checkpoint.py"
        | "scripts/kagiroi_task_recovery.py" => "scripts/tests/kagiroi_fixed_task_storage_test.py",
        "scripts/kagiroi_host_ram_release.py" => {
            return pair(
                "scripts/tests/kagiroi_host_ram_release_test.py",
                DEV_COMMANDS,
            );
        }
        "scripts/kagiroi_debian_browser.py" => {
            return pair(
                "scripts/tests/kagiroi_debian_browser_test.py",
                "scripts/tests/test_kagiroi_distribution_inputs.py",
            );
        }
        "scripts/kagiroi_windows_guest.py" | "scripts/kagiroi_windows_chrome.py" => {
            return pair(
                "scripts/tests/test_kagiroi_windows_guest.py",
                "scripts/tests/test_kagiroi_windows_chrome.py",
            );
        }
        "scripts/kagiroi_windows_chrome_bench.py" => {
            return pair(
                "scripts/tests/test_kagiroi_windows_chrome_bench.py",
                "scripts/tests/test_kagiroi_windows_chrome.py",
            );
        }
        "scripts/kagiroi_assemblium.py" => {
            return pair(
                "scripts/tests/test_kagiroi_assemblium.py",
                "scripts/tests/test_kagiroi_update.py",
            );
        }
        "scripts/kagiroi_shelf_trial.py" => {
            return pair("scripts/tests/test_kagiroi_shelf_trial.py", DEV_COMMANDS);
        }
        "scripts/kagiroi_update.py" => {
            return pair("scripts/tests/test_kagiroi_update.py", DEV_COMMANDS);
        }
        "tools/external_ai_probe/probe_server.py" => {
            "tools/external_ai_probe/tests/probe_server_test.py"
        }
        "tools/kagiroi_resident_client/local_ai_setup.py" => {
            "tools/kagiroi_resident_client/tests/local_ai_setup_test.py"
        }
        "tools/kagiroi_resident_client/rehearsal_client.py"
        | "tools/kagiroi_resident_client/tests/hermes_shape_client.py" => {
            "tools/kagiroi_resident_client/tests/hermes_shape_test.py"
        }
        "tools/kagiroi_resident_client/resident_client.py" => {
            "tools/kagiroi_resident_client/tests/resident_client_test.py"
        }
        "tools/kagiroi_resident_client/team.py" => {
            return pair(
                "tools/kagiroi_resident_client/tests/team_test.py",
                "tools/kagiroi_resident_client/tests/guest_team_test.py",
            );
        }
        "tools/kagiroi_resident_client/guest_learning.py" => {
            return pair(
                "tools/kagiroi_resident_client/tests/guest_learning_test.py",
                "tools/kagiroi_resident_client/tests/guest_team_test.py",
            );
        }
        "tools/kagiroi_resident_client/guest_team.py"
        | "tools/kagiroi_resident_client/guest_worker.py" => {
            "tools/kagiroi_resident_client/tests/guest_team_test.py"
        }
        "tools/kagiroi_resident_client/lab_infer.c"
        | "tools/kagiroi_resident_client/lab_weights.py" => {
            return group(&[LAB_INFER, LAB_PACK, GUEST_LAB]);
        }
        "tools/kagiroi_resident_client/lab_codec.py" => {
            return group(&[LAB_CODEC, LAB_PACK, LAB_SESSION, GUEST_LAB]);
        }
        "tools/kagiroi_resident_client/lab_checks.py" => {
            return group(&[LAB_CHECKS, LAB_SESSION, GUEST_LAB]);
        }
        "tools/kagiroi_resident_client/lab_pack.py" => return pair(LAB_PACK, GUEST_LAB),
        "tools/kagiroi_resident_client/lab_runtime.py"
        | "tools/kagiroi_resident_client/lab_session.py"
        | "tools/kagiroi_resident_client/lab_guest.py"
        | "tools/kagiroi_resident_client/guest_lab.py"
        | "tools/kagiroi_resident_client/lab_example.json" => return pair(LAB_SESSION, GUEST_LAB),
        "tools/kagiroi_resident_client/team_model.py" => {
            "tools/kagiroi_resident_client/tests/team_model_test.py"
        }
        "tools/kagiroi_resident_relay/relay_client.py"
        | "tools/kagiroi_resident_relay/relay_server.py" => {
            "tools/kagiroi_resident_relay/tests/relay_test.py"
        }
        "scripts/kagiroi_self_host_codegen_control.py" => {
            "scripts/tests/test_kagiroi_self_host_codegen.py"
        }
        "scripts/kagiroi_check_identity.py" => "scripts/tests/kagiroi_check_identity_test.py",
        "scripts/kagiroi_runbook_command_scan.py"
        | "scripts/tests/fixtures/runbook_command_governance_cases.json" => RUNBOOK_COMMANDS,
        "scripts/kagiroi_kernel_ledger.py" => "scripts/tests/test_kagiroi_kernel_ledger.py",
        "scripts/kagiroi_ime_dictionary.py"
        | "scripts/kagiroi_ime_mozc.py"
        | "scripts/kagiroi_ime_quality.py" => "scripts/tests/kagiroi_ime_mozc_test.py",
        "scripts/kagiroi_wine_arm64.py"
        | "scripts/wine/kagiroi-arm64.patch"
        | "scripts/wine/processprng.c" => "scripts/tests/test_kagiroi_wine_arm64.py",
        "scripts/kagiroi_windows_web_tool.py" => "scripts/tests/test_kagiroi_windows_web_tool.py",
        "scripts/kagiroi_dev_cycle.py"
        | "scripts/kagiroi_guest_slot.py"
        | "scripts/kagiroi_lane_status.py"
        | "scripts/kagiroi_workbench.py" => DEV_COMMANDS,
        "scripts/kagiroi_dawn_callback.py" | "scripts/kagiroi_dawn_login_browser.py" => {
            DAWN_CALLBACK
        }
        "scripts/kagiroi_dawn_security_key.py"
        | "tools/dawn_fido_host/main.c"
        | "tools/dawn_fido_host/report_policy.c"
        | "tools/dawn_fido_host/report_policy.h"
        | "tools/dawn_fido_host/report_policy_test.c" => DAWN_SECURITY_KEY,
        "scripts/kagiroi_admission_install.py" => HOSTSLOT,
        _ => path,
    };
    Some(vec![id(suite)?])
}

// Both planners expand the same readers before their own normalization.
// Keep the provenance of each obligation, including supplemental ones.
pub fn select<'a>(
    path: &str,
    focus: bool,
    (raw, class, effect): (&'a str, &'a str, &'a str),
) -> impl Iterator<Item = (std::borrow::Cow<'a, str>, &'a str, &'a str)> {
    use std::borrow::Cow;
    let selected = (focus && raw.trim() == "host-gate build-orchestration")
        .then(|| consumers(path).expect("audited suite"));
    let original = selected.is_none().then_some(Cow::Borrowed(raw));
    selected
        .into_iter()
        .flatten()
        .map(|id| Cow::Owned(format!("host-gate {id}")))
        .chain(original)
        .map(move |value| (value, class, effect))
}

/// Unknown provenance, a deletion, or any other input to the bundle keeps
/// the entire bundle. Unrelated gates in a mixed change remain independent.
pub fn can_focus(
    rows: &[Value],
    modified: impl Fn(&str) -> bool,
    added: impl Fn(&str) -> bool,
) -> bool {
    let mut focused = false;
    for row in rows {
        let path = row["path"].as_str().unwrap_or_default();
        let is_modified = modified(path);
        let verification = row["verification"].as_str().unwrap_or_default();
        let requests_bundle = verification
            .split(';')
            .any(|s| s.trim() == "host-gate build-orchestration")
            || crate::gate_plan::supplemental_for_change(path, is_modified)
                .iter()
                .any(|obligation| obligation.verification == "host-gate build-orchestration");
        if requests_bundle {
            // These three exact executable paths have a named behavioral suite. A
            // tracked regular addition can be tested through that same entry.
            let new_command = added(path)
                && matches!(
                    path,
                    "scripts/kagiroi_dev_cycle.py"
                        | "scripts/kagiroi_guest_slot.py"
                        | "scripts/kagiroi_lane_status.py"
                );
            if (!is_modified && !new_command) || consumers(path).is_none() {
                return false;
            }
            focused = true;
        }
    }
    focused
}
