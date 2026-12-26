use super::*;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
use std::os::fd::AsRawFd;

static ROOTED_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(1);

impl RootedDir {
    fn new_temp(&self, parent: &RootedPath, role: &str) -> Result<(RootedTemp, File)> {
        if role.is_empty()
            || !role
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            bail!("ROOTED_ARTIFACT_TEMP_ROLE_INVALID");
        }
        let sequence = ROOTED_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let mut relative = parent.0.parent().unwrap_or(Path::new("")).to_path_buf();
        relative.push(format!(
            ".kagiroi-{}-{sequence}-{role}.tmp",
            std::process::id()
        ));
        let identity = Self::validate_relative(&relative)?;
        let file = self.create_new_identity(&identity)?;
        Ok((
            RootedTemp {
                rooted: self.clone(),
                identity,
                active: true,
            },
            file,
        ))
    }

    pub fn stage_bytes(&self, bytes: &[u8], role: &str) -> Result<RootedTemp> {
        if bytes.is_empty() {
            bail!("ROOTED_ARTIFACT_EMPTY_CONTENT_REJECTED");
        }
        let staging = self.internal_path(Path::new(".guest-command-delta-staging/item"))?;
        self.prepare_output_parent(&staging)?;
        let parent = self.relative_identity(&staging)?;
        let (temp, mut file) = self.new_temp(&parent, role)?;
        file.write_all(bytes)?;
        self.sync_file(&file)?;
        drop(file);
        Ok(temp)
    }

    fn verify_exact_identity(&self, identity: &RootedPath, expected: &[u8]) -> Result<()> {
        let actual = self.read_identity(identity, expected.len() as u64)?;
        if actual != expected {
            bail!("ROOTED_ARTIFACT_EXISTING_CONTENT_CONFLICT");
        }
        Ok(())
    }

    #[cfg(unix)]
    pub fn unlink_identity(&self, identity: &RootedPath) -> Result<()> {
        let (parent, leaf) = match self.open_parent(identity, false) {
            Ok(value) => value,
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|value| value.kind() == std::io::ErrorKind::NotFound) =>
            {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let name = Self::c_name(&leaf)?;
        if unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), 0) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error).context("ROOTED_ARTIFACT_UNLINKAT_FAILED");
            }
        } else {
            self.sync_file(&parent)?;
        }
        Ok(())
    }

    fn sync_identity(&self, identity: &RootedPath) -> Result<()> {
        self.sync_file(&self.open_read_identity(identity)?)?;
        self.sync_file(&self.open_parent(identity, false)?.0)?;
        Ok(())
    }

    #[cfg(unix)]
    pub fn publish_temp(
        &self,
        temp: &mut RootedTemp,
        target: &Path,
        expected_bytes: u64,
        expected_sha256: &str,
    ) -> Result<bool> {
        let expected = self.read_identity(temp.identity(), expected_bytes)?;
        if expected.len() as u64 != expected_bytes
            || hex_lower(&Sha256::digest(&expected)) != expected_sha256
        {
            bail!("ROOTED_ARTIFACT_PREPARED_BINDING_INVALID");
        }
        let target = self.relative_identity(target)?;
        let (source_parent, source_leaf) = self.open_parent(temp.identity(), false)?;
        let (target_parent, target_leaf) = self.open_parent(&target, true)?;
        let source_name = Self::c_name(&source_leaf)?;
        let target_name = Self::c_name(&target_leaf)?;
        let linked = unsafe {
            libc::linkat(
                source_parent.as_raw_fd(),
                source_name.as_ptr(),
                target_parent.as_raw_fd(),
                target_name.as_ptr(),
                0,
            )
        };
        let reused = if linked == 0 {
            false
        } else if std::io::Error::last_os_error().kind() == std::io::ErrorKind::AlreadyExists {
            self.verify_exact_identity(&target, &expected)?;
            true
        } else {
            return Err(std::io::Error::last_os_error()).context("ROOTED_ARTIFACT_LINKAT_FAILED");
        };
        self.unlink_identity(temp.identity())?;
        temp.disarm();
        self.sync_identity(&target)?;
        self.verify_exact_identity(&target, &expected)?;
        Ok(reused)
    }

    pub fn persist_immutable_bytes(&self, target: &Path, bytes: &[u8], role: &str) -> Result<bool> {
        let identity = self.relative_identity(target)?;
        if self.identity_exists(&identity)? {
            self.verify_exact_identity(&identity, bytes)?;
            self.sync_identity(&identity)?;
            return Ok(true);
        }
        let (mut temp, mut file) = self.new_temp(&identity, role)?;
        file.write_all(bytes)?;
        self.sync_file(&file)?;
        drop(file);
        self.publish_temp(
            &mut temp,
            target,
            bytes.len() as u64,
            &hex_lower(&Sha256::digest(bytes)),
        )
    }

    /// Every file of one stream record, in publication order, as one
    /// durability batch. Each file keeps the single-file sequence of
    /// [`Self::persist_immutable_bytes`] (temporary file synced, read back,
    /// linked under its final name, temporary name removed, target and parent
    /// directory synced, read back again). The batch ends with one flush of the
    /// device: when this returns, every content and every published name of
    /// the record is on permanent storage. On any error nothing was flushed as
    /// a success and the caller has no record to acknowledge.
    pub fn persist_immutable_record(&self, files: &[(&Path, &[u8])], role: &str) -> Result<()> {
        let batch = self.begin_durability_batch()?;
        for (target, bytes) in files {
            self.persist_immutable_bytes(target, bytes, role)?;
        }
        batch.flush()?;
        Ok(())
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering::Relaxed;

    /// (fsyncs inside a batch, immediate drive flushes, drive flushes closing a batch)
    fn sync_counts(rooted: &RootedDir) -> (usize, usize, usize) {
        let counts = &rooted.durability.counts;
        (
            counts.batched_fd_syncs.load(Relaxed),
            counts.immediate_full_syncs.load(Relaxed),
            counts.batch_full_syncs.load(Relaxed),
        )
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn record_batch_syncs_every_file_and_name_then_flushes_the_device_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let rooted = RootedDir::open(dir.path())?;
        let root = rooted.root().to_path_buf();
        let chunk = root.join("chunk.klog");
        let record = root.join("record.bin");
        let receipt = root.join("record.json");
        rooted.persist_immutable_record(
            &[
                (chunk.as_path(), b"payload".as_slice()),
                (record.as_path(), b"record".as_slice()),
                (receipt.as_path(), b"{}".as_slice()),
            ],
            "test-record",
        )?;
        // Per file: the temporary file, the directory after the temporary name
        // is removed, the published file, the directory holding its name.
        assert_eq!(sync_counts(&rooted), (12, 0, 1));
        assert_eq!(std::fs::read(&chunk)?, b"payload");
        assert_eq!(std::fs::read(&record)?, b"record");
        assert_eq!(std::fs::read(&receipt)?, b"{}");
        assert_eq!(
            std::fs::read_dir(&root)?.count(),
            3,
            "no temporary name remains"
        );
        // The batch is closed: the next record opens its own.
        drop(rooted.begin_durability_batch()?);

        // A directory level created for the record is synced inside the batch.
        let nested = RootedDir::open(dir.path())?;
        let deep = root.join("klog2/export/record.bin");
        nested.persist_immutable_record(&[(deep.as_path(), b"deep".as_slice())], "test-record")?;
        assert_eq!(sync_counts(&nested), (6, 0, 1));

        // A single file outside a batch keeps one drive flush per sync.
        let single = RootedDir::open(dir.path())?;
        single.persist_immutable_bytes(&root.join("single.bin"), b"single", "test-record")?;
        assert_eq!(sync_counts(&single), (0, 4, 0));
        Ok(())
    }

    // Linux uses sync_all on every file and directory, including records
    // written inside a batch. There is no deferred device flush.
    #[cfg(target_os = "linux")]
    #[test]
    fn record_batch_syncs_every_file_and_name_immediately() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let rooted = RootedDir::open(dir.path())?;
        let chunk = rooted.root().join("chunk.klog");
        let receipt = rooted.root().join("record.json");
        rooted.persist_immutable_record(
            &[(chunk.as_path(), b"payload"), (receipt.as_path(), b"{}")],
            "test-record",
        )?;
        // Each new file requires the temporary file, the directory after
        // unlink, the final file and its directory to reach sync_all.
        assert_eq!(sync_counts(&rooted), (0, 8, 0));
        assert_eq!(std::fs::read(&chunk)?, b"payload");
        assert_eq!(std::fs::read(&receipt)?, b"{}");
        assert_eq!(std::fs::read_dir(rooted.root())?.count(), 2);
        drop(rooted.begin_durability_batch()?);
        Ok(())
    }

    #[test]
    fn failed_record_batch_reports_the_error_without_a_closing_flush() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let rooted = RootedDir::open(dir.path())?;
        let root = rooted.root().to_path_buf();
        let chunk = root.join("chunk.klog");
        let record = root.join("record.bin");
        let receipt = root.join("record.json");
        std::fs::write(&record, b"conflicting earlier publication")?;
        assert!(
            rooted
                .persist_immutable_record(
                    &[
                        (chunk.as_path(), b"payload".as_slice()),
                        (record.as_path(), b"record".as_slice()),
                        (receipt.as_path(), b"{}".as_slice()),
                    ],
                    "test-record",
                )
                .is_err()
        );
        let (_, immediate, closing) = sync_counts(&rooted);
        #[cfg(target_os = "macos")]
        assert_eq!((immediate, closing), (0, 0));
        #[cfg(target_os = "linux")]
        assert_eq!((immediate, closing), (4, 0));
        assert_eq!(std::fs::read(&record)?, b"conflicting earlier publication");
        assert!(
            !receipt.exists(),
            "the receipt is never published after a failure"
        );
        // The failed batch is gone; it cannot be flushed as a success later.
        drop(rooted.begin_durability_batch()?);
        Ok(())
    }
}
