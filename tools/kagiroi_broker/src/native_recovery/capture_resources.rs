//! Recovery before a capture publication journal exists. Partial stdout is
//! retained as a diagnostic; only the signed executable capsule is removed.
use super::{Binding, Cleanup, DEADLINE_MS, publication::Fixed};
use crate::{
    capture, cargo_tool, fsio, hostproc, native_resources::Resources, protected_data as data,
    scheduler::Active,
};
use data::{Blob, Directory};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    sync::atomic::{AtomicI32, Ordering},
};

const PLAN: &str = "capture-resource-recovery-plan.json";
const TERMINAL: &str = "capture-resource-recovery-terminal.json";

pub fn eligible(active: &Active) -> bool {
    let seed = &active.value["result_seed"];
    let Some(command) = seed["command"].as_array().and_then(|v| {
        v.iter()
            .map(|s| s.as_str().map(|s| s.as_bytes().to_vec()))
            .collect::<Option<Vec<_>>>()
    }) else {
        return false;
    };
    active.value["capture"]["required"] == true
        && active.value["wrapper_capsule"]["required"] == true
        && seed["development_cycle_parent_observation"]["required"] == false
        && seed["artifact_writer"]["required"] == false
        && seed["feedback_only_broker_observation"]["required"] == false
        && capture::authorized_command(&command)
}

pub(super) fn paths(active: &Active) -> io::Result<capture::Paths> {
    if !eligible(active) {
        return Err(data::invalid("native_capture_resource_scope_invalid"));
    }
    let text = |key: &str| {
        active.value["capture"][key]
            .as_str()
            .ok_or_else(|| data::invalid("native_capture_resource_path_missing"))
    };
    let root = Path::new(
        active.value["owner_repo_root"]
            .as_str()
            .ok_or_else(|| data::invalid("native_capture_resource_root_missing"))?,
    );
    let journal = Path::new(text("journal_path")?);
    let flight = journal
        .parent()
        .ok_or_else(|| data::invalid("native_capture_flight_missing"))?;
    let value = capture::Paths::new(
        root,
        &active.owner_evidence_root,
        flight,
        &active.action,
        active.epoch,
        &active.nonce,
        text("canonical_path")?,
    )?;
    if value.active_capture() != active.value["capture"] {
        return Err(data::invalid("native_capture_resource_paths_changed"));
    }
    Ok(value)
}

fn require_unpublished(paths: &capture::Paths) -> io::Result<()> {
    if capture::journal::present(&paths.journal)? {
        return Err(data::invalid("native_capture_resource_journal_present"));
    }
    for path in [
        &paths.journal,
        &paths.control,
        &paths.control_stage,
        &paths.anchor,
        &paths.quarantine,
    ] {
        if fsio::lexists(path) {
            return Err(data::invalid(
                "native_capture_resource_publication_frontier_present",
            ));
        }
    }
    // JournalV2 uses a fixed first-publication pair and a mutable journal
    // staging name. Neither is an unpublished-capture cleanup input.
    for entry in fs::read_dir(&paths.flight)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(".native-capture-journal.")
            || [
                paths.journal.with_extension("stage.json"),
                paths.journal.with_extension("write.json"),
            ]
            .contains(&entry.path())
        {
            return Err(data::invalid(
                "native_capture_resource_journal_preparation_present",
            ));
        }
    }
    Ok(())
}

/// Route from durable state, never from a failed parser. Journal recovery is
/// a separate transition and is not silently replaced by this cleanup path.
pub fn unpublished_route(active: &Active) -> io::Result<bool> {
    let paths = paths(active)?;
    if capture::journal::present(&paths.journal)? {
        return Ok(false);
    }
    if [
        &paths.journal,
        &paths.control,
        &paths.control_stage,
        &paths.anchor,
        &paths.quarantine,
    ]
    .iter()
    .any(|p| fsio::lexists(p))
    {
        return Ok(false);
    }
    require_unpublished(&paths)?;
    Ok(true)
}

fn entry_matches_resource(entry: &Value, resources: &Resources) -> bool {
    let Some(stage) = &resources.stdout_stage else {
        return false;
    };
    data::keys(
        entry,
        &[
            "device", "inode", "mode", "size", "mtime_ns", "ctime_ns", "uid",
        ],
    ) && entry["device"] == stage.identity.device
        && entry["inode"] == stage.identity.inode
        && entry["uid"] == stage.identity.uid
        && entry["mode"] == stage.identity.mode
        && entry["size"].as_u64().is_some()
        && entry["mtime_ns"].as_i64().is_some()
        && entry["ctime_ns"].as_i64().is_some()
}

fn observe_output(
    resources: &Resources,
    fence: &mut impl FnMut() -> io::Result<()>,
    deadline: u64,
    interrupt: &AtomicI32,
) -> io::Result<Value> {
    let stage = resources
        .stdout_stage
        .as_ref()
        .ok_or_else(|| data::invalid("native_capture_resource_stdout_missing"))?;
    fence()?;
    let before = fs::symlink_metadata(&stage.path)?;
    stage.identity_at(&stage.path, &[1])?;
    let entry = cargo_tool::entry_identity(&stage.path)?;
    if !before.is_file()
        || before.file_type().is_symlink()
        || before.nlink() != 1
        || !entry_matches_resource(&entry, resources)
        || !stage.directory.unchanged(false)
    {
        return Err(data::invalid("native_capture_partial_output_changed"));
    }
    let before = data::Identity::from(&before);
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&stage.path)?;
    if data::Identity::from(&file.metadata()?) != before {
        return Err(data::invalid("native_capture_partial_output_fd_changed"));
    }
    let mut hash = Sha256::new();
    let mut remaining = before.size;
    let mut bytes = [0u8; 64 * 1024];
    while remaining > 0 {
        if interrupt.load(Ordering::SeqCst) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "native_capture_output_observation_interrupted",
            ));
        }
        if hostproc::monotonic_ms() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "native_capture_output_observation_deadline",
            ));
        }
        let limit = remaining.min(bytes.len() as u64) as usize;
        let count = file.read(&mut bytes[..limit])?;
        if count == 0 {
            return Err(data::invalid("native_capture_partial_output_truncated"));
        }
        hash.update(&bytes[..count]);
        remaining -= count as u64;
    }
    fence()?;
    if file.read(&mut bytes[..1])? != 0
        || data::Identity::from(&file.metadata()?) != before
        || !before.unchanged(&stage.path)
        || !stage.directory.unchanged(false)
    {
        return Err(data::invalid(
            "native_capture_partial_output_changed_during_read",
        ));
    }
    Ok(
        json!({"path":stage.path,"entry_identity":entry,"digest":format!("sha256:{}",hex::encode(hash.finalize())),
        "disposition":"retained_partial_output","acceptance_eligible":false,"release_proof":false}),
    )
}

fn validate_output(value: &Value, resources: &Resources) -> io::Result<()> {
    let stage = resources
        .stdout_stage
        .as_ref()
        .ok_or_else(|| data::invalid("native_capture_resource_stdout_missing"))?;
    if !data::keys(
        value,
        &[
            "path",
            "entry_identity",
            "digest",
            "disposition",
            "acceptance_eligible",
            "release_proof",
        ],
    ) || value["path"] != stage.path.to_string_lossy().as_ref()
        || !entry_matches_resource(&value["entry_identity"], resources)
        || !data::digest(&value["digest"])
        || value["disposition"] != "retained_partial_output"
        || value["acceptance_eligible"] != false
        || value["release_proof"] != false
    {
        return Err(data::invalid(
            "native_capture_partial_output_record_invalid",
        ));
    }
    Ok(())
}

fn output_unchanged(value: &Value, resources: &Resources) -> io::Result<()> {
    validate_output(value, resources)?;
    let stage = resources.stdout_stage.as_ref().unwrap();
    let meta = fs::symlink_metadata(&stage.path)?;
    stage.identity_at(&stage.path, &[1])?;
    if !meta.is_file()
        || meta.file_type().is_symlink()
        || meta.nlink() != 1
        || cargo_tool::entry_identity(&stage.path)? != value["entry_identity"]
        || !stage.directory.unchanged(false)
    {
        return Err(data::invalid("native_capture_retained_output_changed"));
    }
    Ok(())
}

fn require_empty_payload(resources: &Resources) -> io::Result<()> {
    let payload = resources
        .immutable_payload
        .as_ref()
        .ok_or_else(|| data::invalid("native_capture_reserved_payload_missing"))?;
    let identity = payload.identity_at(&payload.path, &[1])?;
    let empty = Blob::read(&payload.path, 0, Some(0o600))?;
    if identity != empty.identity || !empty.unchanged() || !payload.directory.unchanged(true) {
        return Err(data::invalid("native_capture_reserved_payload_changed"));
    }
    Ok(())
}

fn capsule_state(resources: &Resources) -> io::Result<&'static str> {
    super::capsule::state(resources, "capture")
}

fn remove_capsule(
    resources: &Resources,
    owner: &Path,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    super::capsule::remove(resources, owner, "capture", fence)
}

fn plan(
    active: &Active,
    cleanup: &Cleanup,
    binding: &Binding,
    initial: &str,
    output: Value,
) -> io::Result<Value> {
    if cleanup.active_digest != active.digest
        || !matches!(initial, "file_present" | "empty_directory" | "absent")
    {
        return Err(data::invalid(
            "native_capture_resource_initial_state_invalid",
        ));
    }
    validate_output(&output, &binding.launch.resources)?;
    Ok(
        json!({"schema":"kagiroi.build_broker.native_capture_resource_recovery_plan.v1",
        "contract":"NativeCaptureResourceRecoveryV1","active_digest":active.digest,
        "launch_digest":binding.launch.blob.digest,"process_cleanup":cleanup.reference(),
        "initial_capsule_state":initial,"partial_output":output,"reserved_payload_state":"retained_empty","canonical_output_mutated":false,
        "effect_class":"local_execution_resource_cleanup","authorization_mode":"validated_stale_owner_custody",
        "rollback_posture":"preserve_original_and_partial_output","role":"diagnostic_fallback",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false}),
    )
}

fn terminal(plan_path: &Path, plan_digest: &str, value: &Value) -> Value {
    json!({"schema":"kagiroi.build_broker.native_capture_resource_recovery_terminal.v1",
        "contract":"NativeCaptureResourceRecoveryV1","plan":{"path":plan_path,"digest":plan_digest},
        "active_digest":value["active_digest"],"launch_digest":value["launch_digest"],
        "process_cleanup":value["process_cleanup"],"partial_output":value["partial_output"],
        "capsule_state":"absent","reserved_payload_state":"retained_empty","canonical_output_mutated":false,"producer_success_claimed":false,
        "cleanup_complete":true,"complete":true,"role":"diagnostic_fallback",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}

pub struct Closed {
    pub terminal: Blob,
    plan: Blob,
    value: Value,
    binding: Binding,
}
impl Closed {
    pub fn reference(&self) -> Value {
        json!({"required":true,"terminal_path":self.terminal.path,"terminal_digest":self.terminal.digest})
    }
    pub fn unchanged(&self) -> bool {
        self.terminal.unchanged() && self.plan.unchanged() && self.binding.unchanged()
    }
    pub fn components(&self) -> Vec<Vec<u8>> {
        vec![self.plan.bytes.clone(), self.terminal.bytes.clone()]
    }
    pub fn require_current_closed(&self) -> io::Result<()> {
        if !self.unchanged() || capsule_state(&self.binding.launch.resources)? != "absent" {
            return Err(data::invalid("native_capture_resource_cleanup_not_current"));
        }
        require_empty_payload(&self.binding.launch.resources)?;
        output_unchanged(
            &self.value["partial_output"],
            &self.binding.launch.resources,
        )
    }
}

pub fn validate(active: &Active, cleanup: &Cleanup) -> io::Result<Closed> {
    let binding = Binding::load(active)?;
    paths(active)?;
    let root = Directory::private(&active.owner_evidence_root)?;
    let p = Blob::read(&root.path.join(PLAN), fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    let value = p.json()?;
    let expected = plan(
        active,
        cleanup,
        &binding,
        value["initial_capsule_state"].as_str().unwrap_or(""),
        value["partial_output"].clone(),
    )?;
    if p.bytes != data::encode(&expected) {
        return Err(data::invalid("native_capture_resource_plan_invalid"));
    }
    let t = Blob::read(
        &root.path.join(TERMINAL),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    if t.bytes != data::encode(&terminal(&p.path, &p.digest, &value)) {
        return Err(data::invalid("native_capture_resource_terminal_invalid"));
    }
    for stem in [PLAN, TERMINAL] {
        if [format!(".{stem}.stage"), format!(".{stem}.write")]
            .iter()
            .any(|name| fsio::lexists(&root.path.join(name)))
        {
            return Err(data::invalid(
                "native_capture_resource_publication_incomplete",
            ));
        }
    }
    let closed = Closed {
        terminal: t,
        plan: p,
        value,
        binding,
    };
    if !root.unchanged() || !closed.unchanged() || !cleanup.unchanged() {
        return Err(data::invalid("native_capture_resource_inputs_changed"));
    }
    Ok(closed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf, Resources) {
        let temporary = tempfile::tempdir().unwrap();
        let owner = fs::canonicalize(temporary.path()).unwrap().join("owner");
        let path = owner.join("native-cargo-capsule/cargo");
        fsio::create_private_dirs(path.parent().unwrap()).unwrap();
        fs::write(&path, b"prepared fixture executable").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o500)).unwrap();
        let capsule = crate::native_resources::CargoCapsule::from_prepared(
            &owner,
            &cargo_tool::entry_identity(&path).unwrap(),
            &fsio::sha256_label(b"prepared fixture executable"),
        )
        .unwrap();
        (temporary, owner, Resources::capsule(capsule))
    }

    #[test]
    fn interruption_at_each_capsule_removal_edge_resumes_without_touching_output() {
        for stop_at in 1..=3 {
            let (_temporary, owner, resources) = fixture();
            let original = owner.join("original-output");
            let partial = owner.join("partial-output");
            fs::write(&original, b"original").unwrap();
            fs::write(&partial, b"partial").unwrap();
            let original_identity = cargo_tool::entry_identity(&original).unwrap();
            let partial_identity = cargo_tool::entry_identity(&partial).unwrap();
            let mut checkpoint = 0;
            let interrupted = remove_capsule(&resources, &owner, &mut || {
                checkpoint += 1;
                if checkpoint == stop_at {
                    Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "fixture interruption",
                    ))
                } else {
                    Ok(())
                }
            });
            assert_eq!(interrupted.unwrap_err().kind(), io::ErrorKind::Interrupted);
            assert_eq!(
                capsule_state(&resources).unwrap(),
                match stop_at {
                    1 => "file_present",
                    2 => "empty_directory",
                    _ => "absent",
                }
            );
            remove_capsule(&resources, &owner, &mut || Ok(())).unwrap();
            assert_eq!(capsule_state(&resources).unwrap(), "absent");
            assert_eq!(
                cargo_tool::entry_identity(&original).unwrap(),
                original_identity
            );
            assert_eq!(
                cargo_tool::entry_identity(&partial).unwrap(),
                partial_identity
            );
            assert_eq!(fs::read(original).unwrap(), b"original");
            assert_eq!(fs::read(partial).unwrap(), b"partial");
        }
    }

    #[test]
    fn a_reappeared_capsule_directory_is_foreign_even_with_the_same_bytes() {
        let (_temporary, owner, resources) = fixture();
        remove_capsule(&resources, &owner, &mut || Ok(())).unwrap();
        // Linux may give the new directory the inode of the removed one.
        crate::test_files::next_file_time();
        let path = owner.join("native-cargo-capsule/cargo");
        fsio::create_private_dirs(path.parent().unwrap()).unwrap();
        fs::write(&path, b"prepared fixture executable").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(remove_capsule(&resources, &owner, &mut || Ok(())).is_err());
        assert_eq!(fs::read(path).unwrap(), b"prepared fixture executable");
    }

    #[test]
    fn directory_creation_identity_rejects_an_empty_replacement_with_reused_inode_numbers() {
        let (_temporary, owner, mut resources) = fixture();
        remove_capsule(&resources, &owner, &mut || Ok(())).unwrap();
        // Only the creation time still tells the two directories apart.
        crate::test_files::next_file_time();
        let directory = owner.join("native-cargo-capsule");
        fsio::create_private_dirs(&directory).unwrap();
        let metadata = fs::symlink_metadata(&directory).unwrap();
        // Simulate numerical inode reuse in the filesystem predicate. The
        // production record is signed and cannot be rewritten this way.
        let old = resources.cargo_capsule.as_mut().unwrap();
        old.directory.identity.device = metadata.dev();
        old.directory.identity.inode = metadata.ino();
        assert!(remove_capsule(&resources, &owner, &mut || Ok(())).is_err());
        assert!(directory.is_dir());
    }
}

/// Caller holds the scheduler lock. No process or canonical-output effects
/// occur here; the process cleanup must already have closed in this owner.
pub fn recover_unpublished(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    interrupt: &AtomicI32,
) -> io::Result<Closed> {
    let binding = Binding::load(active)?;
    let paths = paths(active)?;
    let root = Directory::private(&active.owner_evidence_root)?;
    let deadline = hostproc::monotonic_ms().saturating_add(DEADLINE_MS);
    let mut fence = || {
        binding.fence(active_path, active, interrupt, deadline)?;
        if cleanup.active_digest != active.digest || !cleanup.unchanged() || !root.unchanged() {
            return Err(data::invalid(
                "native_capture_resource_cleanup_binding_changed",
            ));
        }
        cleanup.require_empty_session()?;
        require_empty_payload(&binding.launch.resources)?;
        require_unpublished(&paths)
    };
    fence()?;
    let slot = Fixed::new(&root.path, PLAN)?;
    let terminal_slot = Fixed::new(&root.path, TERMINAL)?;
    let saved = slot.candidate()?;
    let value = if let Some(bytes) = &saved {
        let value = data::unique_json(bytes)?;
        let expected = plan(
            active,
            cleanup,
            &binding,
            value["initial_capsule_state"].as_str().unwrap_or(""),
            value["partial_output"].clone(),
        )?;
        if data::encode(&expected) != *bytes {
            return Err(data::invalid("native_capture_resource_plan_invalid"));
        }
        expected
    } else {
        let output = observe_output(&binding.launch.resources, &mut fence, deadline, interrupt)?;
        plan(
            active,
            cleanup,
            &binding,
            capsule_state(&binding.launch.resources)?,
            output,
        )?
    };
    output_unchanged(&value["partial_output"], &binding.launch.resources)?;
    let current = capsule_state(&binding.launch.resources)?;
    let initial = value["initial_capsule_state"].as_str().unwrap();
    if (initial == "absent" && current != "absent")
        || (initial == "empty_directory" && current == "file_present")
    {
        return Err(data::invalid("native_capture_resource_frontier_regressed"));
    }
    let saved_terminal = terminal_slot.candidate()?;
    let plan_bytes = data::encode(&value);
    let expected_terminal = data::encode(&terminal(
        &slot.path,
        &fsio::sha256_label(&plan_bytes),
        &value,
    ));
    if let Some(bytes) = &saved_terminal {
        if saved.is_none() || *bytes != expected_terminal || current != "absent" {
            return Err(data::invalid(
                "native_capture_resource_terminal_frontier_invalid",
            ));
        }
    } else {
        for stem in ["result", "publication", "terminal"] {
            if Fixed::owner(&root.path, stem)?.candidate()?.is_some() {
                return Err(data::invalid(
                    "native_capture_resource_unplanned_owner_publication",
                ));
            }
        }
    }
    let p = slot.publish(&plan_bytes, &mut fence)?;
    let mut effect_fence = || {
        fence()?;
        if !p.unchanged() {
            return Err(data::invalid("native_capture_resource_plan_changed"));
        }
        output_unchanged(&value["partial_output"], &binding.launch.resources)
    };
    remove_capsule(&binding.launch.resources, &root.path, &mut effect_fence)?;
    terminal_slot.publish(&expected_terminal, &mut effect_fence)?;
    let closed = validate(active, cleanup)?;
    closed.require_current_closed()?;
    effect_fence()?;
    Ok(closed)
}
