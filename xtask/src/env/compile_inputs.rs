//! Compile input localization, separate from complete artifact identity.
//!
//! Only the reviewed literal option_env! consumers below rely on Cargo's
//! environment dep-info. Unknown/new compile_public keys remain global. The
//! complete digest MUST still bind user-program and kernel no-build stamps.
//! This is build invalidation policy, never execution/release authority.
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

// Cargo tracks env!/option_env! including absence; these paths are the
// reviewed consuming source set. The focused closure test detects drift.
// Dynamic GPU/linker/NET configuration stays in the global fingerprint.
pub(crate) const LOCALIZED_COMPILE_INPUTS: &[(&str, &[&str])] = &[
    (
        "KAGIROI_BOOT_SKIP_VIRTIO_INPUT",
        &["libraryOS/displayos/src/boot/init.rs"],
    ),
    (
        "KAGIROI_DBUS_ACTION_TRIGGER_NO_REPLY",
        &["libraryOS/displayos/src/runtime/tasks/wayland_runtime/core.rs"],
    ),
    (
        "KAGIROI_DBUS_GRANT_EXPECTED_NAME_ON_ACTIVATION",
        &["libraryOS/displayos/src/runtime/tasks/wayland_runtime/core.rs"],
    ),
    (
        "KAGIROI_DBUS_GRANT_EXPECTED_NAME_ON_HELLO",
        &["libraryOS/displayos/src/runtime/tasks/wayland_runtime/core.rs"],
    ),
    (
        "KAGIROI_DBUS_LEGACY_GRANT_ON_HELLO",
        &["libraryOS/displayos/src/runtime/tasks/wayland_runtime/core.rs"],
    ),
    (
        "KAGIROI_DBUS_SYNTHETIC_DESKTOP_SERVICES",
        &["libraryOS/displayos/src/runtime/tasks/wayland_runtime/core.rs"],
    ),
    (
        "KAGIROI_DBUS_SYNTHETIC_LAUNCHER_SENDER",
        &["libraryOS/displayos/src/runtime/tasks/wayland_runtime/core.rs"],
    ),
    (
        "KAGIROI_PROC_MEM_TRACE",
        &["kernel/src/memory/arch/aarch64.rs"],
    ),
    (
        "KAGIROI_PROC_MEM_TRACE_LIMIT",
        &["kernel/src/memory/arch/aarch64.rs"],
    ),
    (
        "KAGIROI_SCHED_RUNQ_DUP_TRACE",
        &["kernel/src/sched/arch/aarch64.rs"],
    ),
    (
        "KAGIROI_SCHED_RUNQ_TRACE",
        &["kernel/src/sched/arch/aarch64.rs"],
    ),
    (
        "KAGIROI_SCHED_RUNQ_TRACE_ALL",
        &["kernel/src/sched/arch/aarch64.rs"],
    ),
    (
        "KAGIROI_SCHED_RUNQ_TRACE_LIMIT",
        &["kernel/src/sched/arch/aarch64.rs"],
    ),
    (
        "KAGIROI_UI_DIAGNOSTIC_SURFACE",
        &["libraryOS/displayos/src/ui/compositor/scene.rs"],
    ),
    (
        "KAGIROI_UI_TEXT_CONSOLE",
        &["libraryOS/displayos/src/boot/init.rs"],
    ),
    (
        "KAGIROI_WAYLAND_BOOTSTRAP_PROGRESS_HANDOFF_FALLBACK_ENABLED",
        &["libraryOS/displayos/src/runtime/tasks/wayland_runtime/core.rs"],
    ),
];

const EXECUTION_INPUT_CONTRACT_JSON: &str =
    include_str!("../../support/execution-input-contract-v1.json");

pub(crate) fn execution_input_contract() -> &'static serde_json::Value {
    static CONTRACT: OnceLock<serde_json::Value> = OnceLock::new();
    CONTRACT.get_or_init(|| {
        let value: serde_json::Value = serde_json::from_str(EXECUTION_INPUT_CONTRACT_JSON)
            .expect("parse tracked execution input contract");
        assert_eq!(
            value.get("schema").and_then(serde_json::Value::as_str),
            Some("kagiroi.execution_input_contract.v1"),
            "execution input contract schema"
        );
        value
    })
}

fn execution_input_contract_contains(class: &str, key: &str) -> bool {
    execution_input_contract()
        .get(class)
        .and_then(serde_json::Value::as_array)
        .is_some_and(|keys| keys.iter().any(|candidate| candidate.as_str() == Some(key)))
}

pub(crate) fn is_runtime_or_secret_build_env(key: &str) -> bool {
    let secret = key.split('_').any(|segment| {
        matches!(
            segment,
            "TOKEN" | "CREDENTIAL" | "CREDENTIALS" | "SECRET" | "PASSWORD"
        )
    });
    secret || execution_input_contract_contains("runtime_resource", key)
}

fn is_compile_public_key(key: &str) -> bool {
    !is_runtime_or_secret_build_env(key) && execution_input_contract_contains("compile_public", key)
}

pub(crate) fn compute_compile_env_fingerprint<I>(pairs: I) -> String
where
    I: IntoIterator<Item = (String, String)>,
{
    compute_build_env_fingerprint(
        pairs
            .into_iter()
            .filter(|(key, _)| is_compile_public_key(key)),
    )
}

pub(crate) fn compute_build_env_fingerprint<I>(pairs: I) -> String
where
    I: IntoIterator<Item = (String, String)>,
{
    let mut pairs: Vec<(String, String)> = pairs.into_iter().collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = Sha256::new();
    for (key, value) in pairs {
        hasher.update(key.as_bytes());
        hasher.update([0]);
        hasher.update(value.as_bytes());
        hasher.update([0]);
    }
    let digest = hasher.finalize();
    hex::encode(digest)
}

pub(crate) fn compute_global_compile_env_fingerprint<I>(pairs: I) -> String
where
    I: IntoIterator<Item = (String, String)>,
{
    compute_compile_env_fingerprint(pairs.into_iter().filter(|(key, _)| {
        !LOCALIZED_COMPILE_INPUTS
            .iter()
            .any(|(local, _)| key == local)
    }))
}
