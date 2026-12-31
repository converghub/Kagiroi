//! The historical line count measures inherited Linux compatibility debt.
//! A change to those bytes needs review even when the total is unchanged.
use super::{
    boundary_policy_repo_root, fs, parse_count_manifest, rust_lexical_tokens, sha256_bytes,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

const REFERENCE: &str =
    "xtask/support/boundary-policy/kernel_linux_personality_inherited_sources.txt";
const REFERENCE_SHA256: &str = "878c6227365b950601b0baa8dafa99a1bf11b5855b08cb2b896096d0e820d51b";

// A move out of the retired tree must never remove a mechanism from review.
// This set is independent of the YAML so dropping a review fails closed.
const ACTIVE_OWNERS: &[&str] = &[
    "kernel/src/arch/aarch64/fido_device.rs",
    "kernel/src/arch/aarch64/fido_events.rs",
    "kernel/src/arch/aarch64/syscall/el0_abort_access.rs",
    "kernel/src/arch/aarch64/syscall/trap_entry.rs",
    "kernel/src/arch/aarch64/usermode/context.rs",
    "kernel/src/cap/call_filter_proof.rs",
    "kernel/src/cap/credential_custody.rs",
    "kernel/src/cap/domain_objects.rs",
    "kernel/src/ipc/channel.rs",
    "kernel/src/ipc/channel_io.rs",
    "kernel/src/ipc/resident_channel.rs",
    "kernel/src/memory/arch/aarch64_image_replacement.rs",
    "kernel/src/memory/arch/aarch64_record.rs",
    "kernel/src/memory/arch/unpublished_file_range.rs",
    "kernel/src/memory/bounded_user_text.rs",
    "kernel/src/memory/data_ceiling.rs",
    "kernel/src/memory/descriptor_mapping.rs",
    "kernel/src/memory/shared_object_io.rs",
    "kernel/src/proc/arch/aarch64_image_replacement.rs",
    "kernel/src/proc/call_filter_active.rs",
    "kernel/src/proc/clone_child.rs",
    "kernel/src/proc/compat_service_binding.rs",
    "kernel/src/proc/descriptor_io.rs",
    "kernel/src/proc/descriptor_table.rs",
    "kernel/src/proc/event_upcall.rs",
    "kernel/src/proc/filter_program_install.rs",
    "kernel/src/proc/image_mutation_batch.rs",
    "kernel/src/proc/own_image_custody.rs",
    "kernel/src/proc/pid_domain.rs",
    "kernel/src/proc/pid_domain_active.rs",
    "kernel/src/proc/resident_call.rs",
    "kernel/src/proc/resident_connections.rs",
    "kernel/src/proc/resident_descriptors.rs",
    "kernel/src/proc/resident_task.rs",
    "kernel/src/proc/succession.rs",
    "kernel/src/proc/svc_redirect.rs",
    "kernel/src/proc/task_resources.rs",
    "kernel/src/proc/task_signals.rs",
    "kernel/src/proc/thread_exit.rs",
    "kernel/src/proc/view_output.rs",
    "kernel/src/sched/config.rs",
    "kernel/src/sched/reservation.rs",
    "kernel/src/sched/wait_request.rs",
    "kernel/src/storage/boot_open.rs",
    "kernel/src/storage/boot_view_runtime.rs",
    "kernel/src/storage/byte_range_lock.rs",
    "kernel/src/storage/read_cursor.rs",
    "kernel/src/storage/workspace_runtime.rs",
];

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Responsibility {
    Protection,
    Isolation,
    ResourceMultiplexing,
    Retirement,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Review {
    path: String,
    responsibility: Responsibility,
    source_sha256: Option<String>,
    kernel_fact: String,
    policy_owner: String,
    policy_function: String,
    test_file: String,
    test_name: String,
}

fn checked_source(root: &Path, path: &str) -> Result<String> {
    let relative = Path::new(path);
    ensure!(
        relative.extension().is_some_and(|e| e == "rs")
            && relative
                .components()
                .all(|p| matches!(p, Component::Normal(_))),
        "expected a repository-relative Rust source path: {path}"
    );
    let full = root.join(relative);
    ensure!(
        full.canonicalize()? == full,
        "indirect review input: {path}"
    );
    fs::read_to_string(full).with_context(|| format!("read review input {path}"))
}

fn review_source(
    path: &str,
    inherited: Option<&str>,
    current: Option<&str>,
    review: Option<&Review>,
) -> Result<()> {
    if inherited == current {
        ensure!(
            inherited.is_some() && review.is_none(),
            "orphan or redundant review: {path}"
        );
        return Ok(());
    }
    let review = review.with_context(|| format!("kernel ownership review required: {path}"))?;
    ensure!(
        !review.kernel_fact.trim().is_empty(),
        "missing kernel-owned fact: {path}"
    );
    ensure!(
        review.source_sha256.as_deref() == current,
        "reviewed bytes differ: {path}"
    );
    ensure!(
        (review.responsibility == Responsibility::Retirement) == current.is_none(),
        "retirement must remove the kernel source: {path}"
    );
    Ok(())
}

pub(super) fn check(actual: &BTreeMap<String, usize>, reviews: &[Review]) -> Result<()> {
    let root = boundary_policy_repo_root().map_err(anyhow::Error::msg)?;
    let raw = fs::read_to_string(root.join(REFERENCE))?;
    ensure!(
        sha256_bytes(raw.as_bytes()) == REFERENCE_SHA256,
        "inherited source register changed"
    );
    let baseline = parse_count_manifest(super::KERNEL_LINUX_PERSONALITY_LINE_BASELINE_PATH)?;
    let mut inherited = BTreeMap::new();
    for row in raw.lines().filter(|row| !row.starts_with('#')) {
        let fields: Vec<_> = row.split('|').collect();
        ensure!(fields.len() == 3, "invalid inherited source row");
        let (path, count, digest) = (fields[0], fields[1].parse::<usize>()?, fields[2]);
        ensure!(
            baseline.get(path) == Some(&count) && inherited.insert(path, digest).is_none(),
            "historical measurement mismatch: {path}"
        );
    }
    ensure!(
        inherited.len() == baseline.len(),
        "incomplete historical measurement"
    );
    ensure!(
        actual.is_empty(),
        "retired kernel compatibility path present"
    );
    let mut reviewed = BTreeMap::new();
    for review in reviews {
        let path = review.path.as_str();
        ensure!(
            reviewed.insert(path, review).is_none(),
            "duplicate kernel ownership review: {path}"
        );
        ensure!(
            Path::new(&review.policy_owner).starts_with("libraryOS"),
            "policy owner must be a libOS or service: {path}"
        );
        let policy = checked_source(&root, &review.policy_owner)?;
        let tokens = rust_lexical_tokens(&policy);
        ensure!(
            tokens
                .windows(3)
                .any(|window| window == ["fn", review.policy_function.as_str(), "("]),
            "missing libOS policy function for {path}: {}",
            review.policy_function
        );
        let test = checked_source(&root, &review.test_file)?;
        let name = &review.test_name;
        ensure!(
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "invalid regression test name: {path}"
        );
        let signature = ["#", "[", "test", "]", "fn", name.as_str(), "("];
        let tokens = rust_lexical_tokens(&test);
        ensure!(
            tokens
                .windows(signature.len())
                .filter(|window| *window == signature)
                .count()
                == 1,
            "expected a unique test function for {path}: {name}"
        );
        if review.responsibility == Responsibility::Retirement {
            ensure!(
                inherited.contains_key(path) && !root.join(path).try_exists()?,
                "retired source still exists or was never inherited: {path}"
            );
        }
    }
    let paths: BTreeSet<&str> = inherited
        .keys()
        .copied()
        .chain(ACTIVE_OWNERS.iter().copied())
        .chain(reviewed.keys().copied())
        .collect();
    let mut issues = Vec::new();
    for path in paths {
        let current = if ACTIVE_OWNERS.contains(&path) {
            Some(sha256_bytes(checked_source(&root, path)?.as_bytes()))
        } else {
            None
        };
        if let Err(error) = review_source(
            path,
            inherited.get(path).copied(),
            current.as_deref(),
            reviewed.get(path).copied(),
        ) {
            issues.push(error.to_string());
        }
    }
    ensure!(issues.is_empty(), "{}", issues.join("\n  "));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_mechanism_review_accepts_growth_and_rejects_unreviewed_replacements() {
        let mut review = Review {
            path: "kernel/src/compat/example.rs".into(),
            responsibility: Responsibility::Protection,
            source_sha256: Some("after".into()),
            kernel_fact: "The kernel owns the mapping generation".into(),
            policy_owner: "libraryOS/ioos/src/lib.rs".into(),
            policy_function: "select_policy".into(),
            test_file: "kernel/src/compat/example.rs".into(),
            test_name: "replaced_mapping_is_rejected".into(),
        };
        let path = review.path.clone();
        assert!(review_source(&path, Some("before"), Some("before"), None).is_ok());
        assert!(review_source(&path, Some("before"), Some("after"), None).is_err());
        assert!(review_source(&path, None, Some("new"), None).is_err());
        assert!(review_source(&path, Some("before"), Some("after"), Some(&review)).is_ok());
        assert!(review_source(&path, Some("before"), Some("different"), Some(&review)).is_err());
        assert!(review_source(&path, Some("before"), None, None).is_err());
        review.responsibility = Responsibility::Retirement;
        review.source_sha256 = None;
        assert!(review_source(&path, Some("before"), None, Some(&review)).is_ok());
        assert!(review_source(&path, Some("before"), Some("after"), Some(&review)).is_err());
    }
}
