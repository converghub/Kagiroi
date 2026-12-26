//! One optional export per producer Task, never a second source of truth.
//! The private parent is the contention domain for cooperating restorers.
//! Charge full file lengths even for clones. No index or lock file to grow.
use super::*;
use crate::util::held_lock::HeldLock;
use guest_service_edit::EXPORT_FILES;
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;

// Bound metadata and work separately from payload, including tiny exports.
// One root plus two directories and three regular files per producer.
const MAX_EXPORTS: usize = 256;

#[derive(Debug, PartialEq, Eq)]
struct Entry {
    directory: u64,
    service: u64,
    files: [(u64, u64, i64, i64); EXPORT_FILES.len()],
}

impl Entry {
    fn bytes(&self) -> u64 {
        self.files.iter().map(|item| item.1).sum()
    }
}

type Inventory = BTreeMap<PathBuf, Entry>;

pub(super) struct Exports {
    root: PathBuf,
    lock: HeldLock,
    before: Inventory,
    limit: u64,
    added: u64,
    pub(super) destination: PathBuf,
    pub(super) present: bool,
}

fn directory(path: &Path, parent: &fs::Metadata) -> Result<u64> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_dir()
            && meta.dev() == parent.dev()
            && meta.uid() == parent.uid()
            && meta.mode() & 0o022 == 0,
        "GUEST_RESTORE_RETAINED_DIRECTORY"
    );
    Ok(meta.ino())
}

fn exact_count(path: &Path, expected: usize) -> Result<()> {
    let mut entries = fs::read_dir(path)?;
    for _ in 0..expected {
        entries.next().context("GUEST_RESTORE_RETAINED_LAYOUT")??;
    }
    ensure!(entries.next().is_none(), "GUEST_RESTORE_RETAINED_LAYOUT");
    Ok(())
}

fn inspect(path: &Path, parent: &fs::Metadata) -> Result<Entry> {
    let id = directory(path, parent)?;
    let service = path.join("service");
    let sub = directory(&service, parent)?;
    // Only inspect metadata for other Tasks. Unknown entries and partial
    // exports (including interrupted staging) need explicit reconciliation.
    exact_count(path, 1)?;
    exact_count(&service, EXPORT_FILES.len())?;
    let mut files = [(0, 0, 0, 0); EXPORT_FILES.len()];
    for (slot, (name, limit)) in files.iter_mut().zip(EXPORT_FILES) {
        let meta = service.join(name).symlink_metadata()?;
        ensure!(
            meta.is_file()
                && meta.dev() == parent.dev()
                && meta.uid() == parent.uid()
                && meta.nlink() == 1
                && meta.mode() & 0o7777 == 0o400
                && (1..=limit).contains(&meta.len()),
            "GUEST_RESTORE_RETAINED_FILE"
        );
        *slot = (meta.ino(), meta.len(), meta.mtime(), meta.mtime_nsec());
    }
    Ok(Entry {
        directory: id,
        service: sub,
        files,
    })
}

fn inventory(lock: &fs::File, root: &Path, pending: Option<&Path>) -> Result<Inventory> {
    let held = lock.metadata()?;
    ensure!(
        directory(root, &held)? == held.ino() && held.mode() & 0o077 == 0,
        "GUEST_RESTORE_RETAINED_ROOT_CHANGED"
    );
    let mut all = Inventory::new();
    for child in fs::read_dir(root)? {
        ensure!(all.len() < MAX_EXPORTS, "GUEST_RESTORE_RETAINED_COUNT");
        let child = child?;
        let path = child.path();
        if Some(path.as_path()) != pending {
            let name = child.file_name();
            let id = name.to_str().context("GUEST_RESTORE_RETAINED_ID")?;
            kagiroi_task_runtime::validate_task_id(id)?;
        }
        let prior = all.insert(path.clone(), inspect(&path, &held)?);
        ensure!(prior.is_none(), "GUEST_RESTORE_RETAINED_DUPLICATE");
    }
    Ok(all)
}

impl Exports {
    pub(super) fn admit(
        root: &Path,
        store: &Path,
        id: &str,
        limit: u64,
        output: u64,
    ) -> Result<Self> {
        kagiroi_task_runtime::validate_task_id(id)?;
        let lock = fs::File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(root)?;
        let root = root.canonicalize()?;
        ensure!(
            root.to_str().is_some()
                && !root.starts_with(store)
                && !store.starts_with(&root)
                && lock.metadata()?.uid() == store.metadata()?.uid(),
            "GUEST_RESTORE_RETAINED_ROOT"
        );
        let lock = HeldLock::exclusive(lock).context("GUEST_RESTORE_RETAINED_BUSY")?;
        let destination = root.join(id);
        let before = inventory(&lock, &root, None)?;
        let present = before.contains_key(&destination);
        ensure!(
            present || before.len() < MAX_EXPORTS,
            "GUEST_RESTORE_RETAINED_COUNT"
        );
        let added = if present { 0 } else { output };
        let total = before.values().map(Entry::bytes).sum::<u64>();
        ensure!(
            total.checked_add(added).is_some_and(|n| n <= limit),
            "GUEST_RESTORE_RETAINED_LIMIT held={total} additional={added} limit={limit}"
        );
        Ok(Self {
            root,
            lock,
            before,
            limit,
            added,
            destination,
            present,
        })
    }

    // Check again while the new files are still private and disposable.
    // Renaming the directory in the same parent adds no further payload.
    pub(super) fn checked(&self, pending: Option<&Path>) -> Result<Value> {
        let mut current = inventory(&self.lock, &self.root, pending)?;
        let count = current.len();
        let staged = match pending {
            Some(path) => current
                .remove(path)
                .context("GUEST_RESTORE_RETAINED_STAGE")?
                .bytes(),
            None => 0,
        };
        ensure!(
            self.before == current && self.added == staged,
            "GUEST_RESTORE_RETAINED_CHANGED"
        );
        let held = current.values().map(Entry::bytes).sum::<u64>();
        let entries = 1 + (count * (2 + EXPORT_FILES.len())) as u64;
        let usage = storage::usage(&self.root, entries + 1);
        ensure!(
            usage.complete && usage.entries == entries,
            "GUEST_RESTORE_RETAINED_USAGE"
        );
        Ok(json!({
            "artifact_dir": self.destination, "reused":self.present,
            "max_retained_bytes":self.limit, "prior_file_bytes":held,
            "staged_file_bytes":staged, "total_file_bytes":held + staged,
            "exports":count, "max_exports":MAX_EXPORTS,
            "at_check":{"entries":usage.entries, "logical_bytes":usage.logical_bytes,
                "allocated_bytes":usage.allocated_bytes, "owned_bytes":usage.owned_bytes,
                "clone_aware":usage.clone_aware}
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(path: &Path) -> Result<()> {
        fs::create_dir_all(path.join("service"))?;
        for (name, _) in EXPORT_FILES {
            let mut f = fs::File::options()
                .create_new(true)
                .write(true)
                .mode(0o400)
                .open(path.join("service").join(name))?;
            f.write_all(&[7; 64])?;
        }
        Ok(())
    }

    #[test]
    fn charge_all_generations_and_serialize_staging() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let store = base.join("store");
        let root = base.join("retained");
        fs::create_dir(&store)?;
        fs::create_dir(&root)?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        let one = format!("task-{}", "1".repeat(64));
        let two = format!("task-{}", "2".repeat(64));
        let admit = |limit| Exports::admit(&root, &store, &two, limit, 192);
        fixture(&root.join(&one))?;
        assert!(admit(383).is_err());
        let held = admit(384)?;
        assert!(!held.present);
        assert!(admit(384).is_err());
        let (stage, _) = staging(&store, &held.destination)?;
        fixture(stage.path())?;
        let result = held.checked(Some(stage.path()))?;
        assert_eq!(result["exports"], 2);
        assert_eq!(result["prior_file_bytes"], 192);
        assert_eq!(result["total_file_bytes"], 384);
        assert_eq!(result["at_check"]["entries"], 11);
        // An extra write outside the protocol is not covered by our lock.
        fs::write(root.join("unknown"), [0])?;
        assert!(held.checked(Some(stage.path())).is_err());
        drop(held);
        fs::remove_file(root.join("unknown"))?;
        assert!(admit(384).is_err());
        drop(stage);
        assert!(admit(384).is_ok());
        let file = root.join(one).join("service/diagnosticsos.elf");
        let other = base.join("other");
        fs::hard_link(&file, &other)?;
        assert!(admit(384).is_err());
        fs::remove_file(&file)?;
        std::os::unix::fs::symlink(&other, &file)?;
        assert!(admit(384).is_err());
        assert_eq!(fs::read(other)?, [7; 64]);
        Ok(())
    }
}
