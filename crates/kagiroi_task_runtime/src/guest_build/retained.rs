//! Keep each verified service independently readable. A previous Task is only
//! a physical copy hint: the current guest supplies every byte, including the
//! per-run journal. No reference to a different Task is needed for recovery.
use super::{GuestBuildAttempt, GuestBuildOutcomeV1, SERVICE_BUNDLE};
use crate::maintenance_budget::{MaintenanceBudget, MaintenanceLimits};
use crate::{ArtifactRefV1, TaskError, TaskEventV1, TaskState, domain, durable_fs, sha256};
use std::fs::File;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::Duration;

const BLOCK: usize = 4096;

fn previous(
    attempt: &GuestBuildAttempt,
    outcome: &GuestBuildOutcomeV1,
    limit: u64,
) -> Option<(File, Vec<u8>)> {
    // Bound both the inventory and the strict replays. Never queue behind
    // another Task's writer, or use a partial projection as a receipt.
    let budget = MaintenanceBudget::new(
        MaintenanceLimits {
            max_tasks: 8,
            max_entries: 4096,
            max_hash_bytes: 16 << 20,
            max_duration: Duration::from_millis(100).min(
                attempt
                    .deadline
                    .saturating_duration_since(std::time::Instant::now()),
            ),
        },
        Default::default(),
    );
    let store = &attempt.store;
    let mut hints = Vec::new();
    for id in store.task_ids_bounded(&budget).ok()? {
        if id == attempt.id {
            continue;
        }
        budget.entries(1).ok()?;
        let path = store.task_dir(&id).ok()?.join(SERVICE_BUNDLE);
        if let Ok(meta) = path.symlink_metadata()
            && meta.is_file()
            && meta.len() <= limit
        {
            hints.push((meta.modified().ok(), id, path));
        }
    }
    hints.sort_unstable();
    for (_, id, path) in hints.into_iter().rev() {
        budget.task().ok()?;
        let Ok(task) = store.load_bounded(&id, &budget) else {
            continue;
        };
        let Some(TaskEventV1::GuestBuildFinished { receipt }) =
            task.events.last().map(|e| &e.payload)
        else {
            continue;
        };
        if task.state != TaskState::Completed
            || !task.guest_actual
            || !task.verification_passed
            || task.cancel_requested
            || &receipt.outcome != outcome
        {
            continue;
        }
        let Some(item) = &receipt.service_bundle else {
            continue;
        };
        if item.bytes <= limit && item.name == SERVICE_BUNDLE {
            budget.hash_bytes(item.bytes).ok()?;
            if let Some(file) = checked_source(&path, item) {
                budget.check().ok()?;
                return Some(file);
            }
        }
    }
    None
}

fn checked_source(path: &Path, item: &ArtifactRefV1) -> Option<(File, Vec<u8>)> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.mode() & 0o7777 != 0o600
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.len() != item.bytes
    {
        return None;
    }
    let mut data = vec![0; item.bytes as usize];
    file.read_exact_at(&mut data, 0).ok()?;
    (sha256(&data) == item.sha256).then_some((file, data))
}

/// Only a miss before creating a staging file may fall back to a full save.
/// Once the clone exists, a failure is an unfinished publication.
pub(super) fn publish_clone(
    attempt: &GuestBuildAttempt,
    outcome: &GuestBuildOutcomeV1,
    bytes: &[u8],
    limit: u64,
) -> Result<bool, TaskError> {
    if bytes.len() < 2 * BLOCK {
        return Ok(false);
    }
    let Some((original, old)) = previous(attempt, outcome, limit) else {
        return Ok(false);
    };
    publish(&attempt.dir, &original, old, bytes)
}

fn publish(dir: &Path, original: &File, mut old: Vec<u8>, bytes: &[u8]) -> Result<bool, TaskError> {
    let staging = dir.join(durable_fs::next_name(SERVICE_BUNDLE));
    let clone = match crate::tree_clone::clone_private(original, &staging, old.len() as u64) {
        Ok(file) => file,
        Err(reason) => match staging.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            _ => return Err(domain::rejected(format!("guest_bundle_clone:{reason}"))),
        },
    };
    if clone.metadata()?.len() != old.len() as u64 {
        return Err(domain::rejected("guest_bundle_clone_length"));
    }
    for (i, chunk) in bytes.chunks(BLOCK).enumerate() {
        let at = i * BLOCK;
        if old.get(at..at + chunk.len()) != Some(chunk) {
            clone.write_all_at(chunk, at as u64)?;
        }
    }
    if old.len() > bytes.len() {
        clone.set_len(bytes.len() as u64)?;
    }
    crate::durable::sync(&clone)?;
    old.resize(bytes.len(), 0);
    clone.read_exact_at(&mut old, 0)?;
    let held = clone.metadata()?;
    let named = staging.symlink_metadata()?;
    if held.len() != bytes.len() as u64
        || held.nlink() != 1
        || held.mode() & 0o7777 != 0o600
        || (held.dev(), held.ino()) != (named.dev(), named.ino())
        || old != bytes
    {
        return Err(domain::rejected("guest_bundle_clone_changed"));
    }
    durable_fs::publish_rename(&staging, &dir.join(SERVICE_BUNDLE))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn source_must_be_private_intact_and_unaliased() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(SERVICE_BUNDLE);
        let item = crate::runner::save(temp.path(), SERVICE_BUNDLE, b"original").unwrap();
        let link = temp.path().join("alias");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(checked_source(&link, &item).is_none());
        fs::remove_file(&link).unwrap();
        fs::hard_link(&path, &link).unwrap();
        assert!(checked_source(&path, &item).is_none());
        fs::remove_file(&link).unwrap();
        assert!(checked_source(&path, &item).is_some());
        fs::write(&path, b"modified").unwrap();
        assert!(checked_source(&path, &item).is_none());
    }

    #[test]
    fn publication_rechecks_bytes_and_never_overwrites_a_generation() {
        let temp = tempfile::tempdir().unwrap();
        let data = vec![17; 4 * BLOCK];
        let path = temp.path().join(SERVICE_BUNDLE);
        let item = crate::runner::save(temp.path(), SERVICE_BUNDLE, &data).unwrap();
        for len in [data.len(), data.len() + 1, data.len() - 1] {
            let dir = tempfile::tempdir_in(temp.path()).unwrap();
            let (file, old) = checked_source(&path, &item).unwrap();
            let mut wanted = data.clone();
            wanted.resize(len, 42);
            wanted[1] ^= 1;
            if !publish(dir.path(), &file, old, &wanted).unwrap() {
                return; // No clone support on this volume.
            }
            let (file, old) = checked_source(&path, &item).unwrap();
            assert!(publish(dir.path(), &file, old, &data).is_err());
            assert_eq!(fs::read(dir.path().join(SERVICE_BUNDLE)).unwrap(), wanted);
            assert_eq!(fs::read(&path).unwrap(), data);
        }
        let dir = tempfile::tempdir_in(temp.path()).unwrap();
        let (file, old) = checked_source(&path, &item).unwrap();
        // Simulate a write between the digest check and cloning. An unchanged
        // block would be wrong if the new inode were trusted without readback.
        fs::write(&path, vec![18; data.len()]).unwrap();
        assert!(publish(dir.path(), &file, old, &data).is_err());
        assert!(!dir.path().join(SERVICE_BUNDLE).exists());
    }
}
