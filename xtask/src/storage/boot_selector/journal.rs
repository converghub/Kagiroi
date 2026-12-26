use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    schema: u32,
    index: u64,
    previous: String,
    state: State,
    checksum: String,
    #[serde(default)]
    transition: Option<Transition>,
}
fn checksum(index: u64, previous: &str, state: &State) -> Result<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&(
        "kagiroi.boot-selector.v1",
        index,
        previous,
        state,
    ))?)))
}

pub(super) struct Journal {
    root: std::path::PathBuf,
    owner: fs::File,
    owner_pid: u32,
    index: u64,
    pub(super) head: String,
    state: Option<State>,
}
impl Drop for Journal {
    fn drop(&mut self) {
        // A concurrent fork can temporarily inherit the open file description
        // before exec closes the CLOEXEC descriptor. Only the acquiring
        // process may release the lock when its transaction actually ends.
        if std::process::id() == self.owner_pid {
            let _ = self.owner.unlock();
        }
    }
}

impl Journal {
    pub(super) fn open(root: &Path, create: bool) -> Result<Self> {
        if create {
            fs::DirBuilder::new().mode(0o700).create(root)?;
            fs::File::open(root.parent().context("BOOT_SELECTOR_PARENT")?)?.sync_all()?;
        }
        let meta = fs::symlink_metadata(root)?;
        ensure!(
            meta.is_dir()
                && meta.mode() & 0o777 == 0o700
                && meta.uid() == unsafe { libc::geteuid() },
            "BOOT_SELECTOR_DIRECTORY"
        );
        let owner = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(root.join("owner.lock"))?;
        let meta = owner.metadata()?;
        ensure!(
            meta.is_file()
                && meta.nlink() == 1
                && meta.uid() == unsafe { libc::geteuid() }
                && meta.mode() & 0o077 == 0,
            "BOOT_SELECTOR_LOCK"
        );
        owner.try_lock().context("BOOT_SELECTOR_BUSY")?;
        let mut log = Self {
            root: root.into(),
            owner,
            owner_pid: std::process::id(),
            index: 0,
            head: "0".repeat(64),
            state: None,
        };
        let mut entries = Vec::new();
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_str().context("BOOT_SELECTOR_NAME")?;
            if name == "owner.lock" || name.starts_with(".pending-") {
                continue;
            }
            ensure!(
                entry.file_type()?.is_dir() && name.len() == 21 && name.starts_with("step-"),
                "BOOT_SELECTOR_ENTRY"
            );
            entries.push(name.to_owned());
        }
        entries.sort();
        for name in entries {
            let index = log.index.checked_add(1).context("BOOT_SELECTOR_INDEX")?;
            ensure!(
                name == format!("step-{index:016x}"),
                "BOOT_SELECTOR_JOURNAL_GAP"
            );
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(root.join(name).join("state.json"))?;
            ensure!(
                file.metadata()?.is_file() && file.metadata()?.len() <= 1024 * 1024,
                "BOOT_SELECTOR_RECORD_SIZE"
            );
            let mut bytes = Vec::new();
            file.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
            let row: Entry = serde_json::from_slice(&bytes)?;
            ensure!(
                row.index == index && row.previous == log.head,
                "BOOT_SELECTOR_CHAIN"
            );
            match (row.schema, &row.transition) {
                (2, Some(event)) => {
                    let expected = event.apply(log.state.as_ref(), &log.head)?;
                    let hash = Self::event_checksum(index, &log.head, event, &expected)?;
                    ensure!(
                        row.state == expected && row.checksum == hash,
                        "BOOT_SELECTOR_TRANSITION"
                    );
                }
                // The only legacy state published by the bootstrap-only smoke
                // contained no grant. Never reconstruct an approval from a snapshot.
                (1, None) if index == 1 => {
                    let init = Transition::Initialize(row.state.clone());
                    init.apply(None, &log.head)?;
                    ensure!(
                        row.checksum == checksum(index, &log.head, &row.state)?,
                        "BOOT_SELECTOR_CHECKSUM"
                    );
                }
                _ => anyhow::bail!("BOOT_SELECTOR_JOURNAL_VERSION"),
            }
            fs::File::open(root.join(format!("step-{index:016x}")))?.sync_all()?;
            log.head = row.checksum;
            log.index = index;
            log.state = Some(row.state);
        }
        fs::File::open(root)?.sync_all()?;
        Ok(log)
    }
    pub(super) fn state(&self) -> Result<&State> {
        self.state.as_ref().context("BOOT_SELECTOR_NOT_INITIALIZED")
    }
    pub(super) fn initialize(&mut self, state: State) -> Result<()> {
        self.change(Transition::Initialize(state))
    }
    fn event_checksum(index: u64, head: &str, event: &Transition, state: &State) -> Result<String> {
        Ok(hex::encode(Sha256::digest(serde_json::to_vec(&(
            "kagiroi.boot-selector.v2",
            index,
            head,
            event,
            state,
        ))?)))
    }
    pub(super) fn change(&mut self, event: Transition) -> Result<()> {
        match &event {
            Transition::Initialize(state) => {
                ensure!(state.policy.uses_ml_dsa(), "BOOT_ML_DSA_KEYS_REQUIRED")
            }
            Transition::Stage(_)
            | Transition::Trial(_)
            | Transition::Promote(_)
            | Transition::Rollback(_)
            | Transition::Security(_) => ensure!(
                self.state()?.policy.uses_ml_dsa(),
                "BOOT_KEY_ROTATION_REQUIRED"
            ),
            _ => {}
        }
        let state = event.apply(self.state.as_ref(), &self.head)?;
        let index = self.index.checked_add(1).context("BOOT_SELECTOR_INDEX")?;
        let hash = Self::event_checksum(index, &self.head, &event, &state)?;
        let row = Entry {
            schema: 2,
            index,
            previous: self.head.clone(),
            state: state.clone(),
            checksum: hash.clone(),
            transition: Some(event),
        };
        let pending = tempfile::Builder::new()
            .prefix(".pending-")
            .tempdir_in(&self.root)?;
        let mut data = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o400)
            .open(pending.path().join("state.json"))?;
        let bytes = serde_json::to_vec(&row)?;
        // Never publish a row that the bounded replay path cannot reopen.
        ensure!(bytes.len() <= 1024 * 1024, "BOOT_SELECTOR_RECORD_SIZE");
        data.write_all(&bytes)?;
        data.sync_all()?;
        fs::File::open(pending.path())?.sync_all()?;
        let destination = self.root.join(format!("step-{index:016x}"));
        kagiroi_task_runtime::guest_build::publish_boot_artifacts(pending.path(), &destination)?;
        self.index = index;
        self.head = hash;
        self.state = Some(state);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_owner_releases_its_lock_with_a_duplicate_description_alive() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("selector");
        let log = Journal::open(&root, true).unwrap();
        let duplicate = log.owner.try_clone().unwrap();
        assert!(Journal::open(&root, false).is_err());

        drop(log);
        let next = Journal::open(&root, false).unwrap();
        drop(duplicate);
        assert!(Journal::open(&root, false).is_err());
        drop(next);
        assert!(Journal::open(&root, false).is_ok());
    }
}
