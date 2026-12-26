//! A successful producer may finish only the publication fixed by its original
//! owner. Missing or partial plans do not turn into a fresh producer decision:
//! an owner stopped before its plan closes as a failure (no result) or keeps
//! its observed failure (forward); an observed success without a plan is
//! preserved and rejected.
use super::{Binding, Cleanup};
use crate::{
    fsio, prebuilt, protected_data as data,
    scheduler::{Active, Custody},
};
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicI32, Ordering},
};

pub fn eligible(active: &Active) -> bool {
    let seed = &active.value["result_seed"];
    let Some(command) = seed["command"].as_array().and_then(|args| {
        args.iter()
            .map(|arg| arg.as_str().map(|s| s.as_bytes().to_vec()))
            .collect::<Option<Vec<_>>>()
    }) else {
        return false;
    };
    active.custody == Custody::Native
        && active.execution_class == "authority-free-local-diagnostic"
        && active.value["capture"]["required"] == false
        && active.value["wrapper_capsule"]["required"] == false
        && seed["development_cycle_parent_observation"]["required"] == false
        && seed["artifact_writer"]["required"] == false
        && seed["feedback_only_broker_observation"]["required"] == false
        && prebuilt::Profile::detect(&command).is_some()
}
/// Any part of the original durable publication plan. Without one, the
/// producer has no recovery-completable success; see `owner` and `forward`.
pub fn planned(active: &Active) -> bool {
    [
        prebuilt::publication::PLAN,
        ".prebuilt-publication-plan.json.stage",
        ".prebuilt-publication-plan.json.write",
    ]
    .iter()
    .any(|name| fsio::lexists(&active.owner_evidence_root.join(name)))
}
pub fn load(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    interrupt: &AtomicI32,
    deadline: u64,
) -> io::Result<prebuilt::publication::Publication> {
    if !eligible(active) || cleanup.active_digest != active.digest || !cleanup.unchanged() {
        return Err(data::invalid("native_prebuilt_recovery_scope_invalid"));
    }
    let binding = Binding::load(active)?;
    binding.fence(active_path, active, interrupt, deadline)?;
    cleanup.require_empty_session()?;
    let root = Path::new(active.value["owner_repo_root"].as_str().unwrap_or(""));
    let publication = prebuilt::publication::Publication::load_until(
        root,
        &active.generation,
        &active.action,
        &active.owner_evidence_root,
        &active.digest,
        deadline,
    )?;
    publication.stamp_frontier()?;
    binding.fence(active_path, active, interrupt, deadline)?;
    if interrupt.load(Ordering::SeqCst) != 0 || !cleanup.unchanged() {
        return Err(data::invalid("native_prebuilt_recovery_inputs_changed"));
    }
    cleanup.require_empty_session()?;
    Ok(publication)
}
