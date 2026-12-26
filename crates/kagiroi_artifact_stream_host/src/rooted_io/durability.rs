//! Phase-scoped durable publication on macOS. Each touched FD still reaches
//! fsync. A full drive flush per device then closes the phase before its caller
//! may publish dependent authority. Other platforms and immediate callers keep
//! File::sync_all; there is no environment-controlled durability bypass.

use super::*;
use std::sync::Mutex;

#[derive(Debug, Default)]
pub struct Durability {
    pending: Mutex<Option<PendingBatch>>,
    /// Test seam: how many syncs took which form.
    #[cfg(test)]
    pub(super) counts: SyncCounts,
}

#[cfg(test)]
#[derive(Debug, Default)]
pub(super) struct SyncCounts {
    /// `fsync` of one FD inside a batch (no drive flush yet).
    pub(super) batched_fd_syncs: std::sync::atomic::AtomicUsize,
    /// `File::sync_all` outside a batch (a drive flush each on macOS).
    pub(super) immediate_full_syncs: std::sync::atomic::AtomicUsize,
    /// Drive flushes that closed a batch (one per device).
    pub(super) batch_full_syncs: std::sync::atomic::AtomicUsize,
}

#[derive(Debug, Default)]
struct PendingBatch {
    devices: BTreeMap<u64, PendingDevice>,
    failed: bool,
}

#[derive(Debug)]
struct PendingDevice {
    anchor: File,
    #[cfg(target_os = "macos")]
    regular: bool,
}

pub struct DurabilityBatch {
    durability: Arc<Durability>,
}

impl Durability {
    pub fn begin(self: &Arc<Self>) -> Result<DurabilityBatch> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| anyhow::anyhow!("ROOTED_DURABILITY_POISONED"))?;
        if pending.is_some() {
            bail!("ROOTED_DURABILITY_BATCH_ALREADY_ACTIVE");
        }
        *pending = Some(PendingBatch::default());
        Ok(DurabilityBatch {
            durability: self.clone(),
        })
    }

    pub fn sync_file(&self, file: &File) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            let mut pending = self
                .pending
                .lock()
                .map_err(|_| anyhow::anyhow!("ROOTED_DURABILITY_POISONED"))?;
            if let Some(batch) = pending.as_mut() {
                if batch.failed {
                    bail!("ROOTED_DURABILITY_BATCH_FAILED");
                }
                let devices = &mut batch.devices;
                let result = (|| -> Result<()> {
                    let metadata = file.metadata()?;
                    // Keep an FD, never a pathname to reopen. Prefer a regular file
                    // for F_FULLFSYNC; directory-only devices retain sync_all's
                    // existing platform behavior. Device keys come from fstat.
                    let device = metadata.dev();
                    let regular = metadata.is_file();
                    if !devices.contains_key(&device) || (regular && !devices[&device].regular) {
                        devices.insert(
                            device,
                            PendingDevice {
                                anchor: file.try_clone()?,
                                regular,
                            },
                        );
                    }
                    if unsafe { libc::fsync(file.as_raw_fd()) } != 0 {
                        return Err(std::io::Error::last_os_error())
                            .context("ROOTED_DURABILITY_FSYNC_FAILED");
                    }
                    #[cfg(test)]
                    self.counts
                        .batched_fd_syncs
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    Ok(())
                })();
                if result.is_err() {
                    batch.failed = true;
                }
                return result;
            }
        }
        let result = file.sync_all().context("ROOTED_DURABILITY_SYNC_FAILED");
        #[cfg(test)]
        if result.is_ok() {
            self.counts
                .immediate_full_syncs
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if result.is_err() {
            let mut pending = self
                .pending
                .lock()
                .map_err(|_| anyhow::anyhow!("ROOTED_DURABILITY_POISONED"))?;
            if let Some(batch) = pending.as_mut() {
                batch.failed = true;
            }
        }
        result
    }
}

impl DurabilityBatch {
    pub fn flush(&self) -> Result<usize> {
        self.flush_with(File::sync_all)
    }

    fn flush_with(&self, mut full_sync: impl FnMut(&File) -> std::io::Result<()>) -> Result<usize> {
        let mut pending = self
            .durability
            .pending
            .lock()
            .map_err(|_| anyhow::anyhow!("ROOTED_DURABILITY_POISONED"))?;
        let batch = pending
            .as_mut()
            .context("ROOTED_DURABILITY_BATCH_INACTIVE")?;
        if batch.failed {
            bail!("ROOTED_DURABILITY_BATCH_FAILED");
        }
        let devices = &mut batch.devices;
        let count = devices.len();
        // On Apple, sync_all requests F_FULLFSYNC: all preceding fsync writes
        // to this device must reach permanent storage before this returns.
        // Retain every anchor on failure; never turn partial flush into success.
        for device in devices.values() {
            if let Err(error) = full_sync(&device.anchor) {
                batch.failed = true;
                return Err(error).context("ROOTED_DURABILITY_FULL_SYNC_FAILED");
            }
            #[cfg(test)]
            self.durability
                .counts
                .batch_full_syncs
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        devices.clear();
        Ok(count)
    }
}

impl Drop for DurabilityBatch {
    fn drop(&mut self) {
        // An error path has no successful publication result. It may leave only
        // uncommitted orphans (or an earlier durable phase), never authority
        // depending on a phase that failed to flush. Do not retry in Drop.
        if let Ok(mut pending) = self.durability.pending.lock() {
            *pending = None;
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn failed_fd_sync_invalidates_the_whole_batch() -> Result<()> {
        let durability = Arc::new(Durability::default());
        let batch = durability.begin()?;
        let (socket, _peer) = std::os::unix::net::UnixStream::pair()?;
        let invalid = File::from(std::os::fd::OwnedFd::from(socket));
        assert!(durability.sync_file(&invalid).is_err());
        assert!(
            batch
                .flush_with(|_| panic!("do not hide an earlier fsync failure"))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn failed_device_flush_preserves_pending_state_and_fails_closed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let durability = Arc::new(Durability::default());
        let batch = durability.begin()?;
        // Two device slots exercise partial completion without mounting a new
        // filesystem or pretending these fixture files are different devices.
        for device in [1, 2] {
            durability
                .pending
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .devices
                .insert(
                    device,
                    PendingDevice {
                        anchor: File::create(dir.path().join(format!("{device}")))?,
                        regular: true,
                    },
                );
        }
        let mut calls = 0;
        assert!(
            batch
                .flush_with(|_| {
                    calls += 1;
                    if calls == 2 {
                        Err(std::io::Error::from_raw_os_error(libc::EIO))
                    } else {
                        Ok(())
                    }
                })
                .is_err()
        );
        assert_eq!(calls, 2);
        assert_eq!(
            durability
                .pending
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .devices
                .len(),
            2
        );
        assert!(
            batch
                .flush_with(|_| panic!("failed batch must never retry"))
                .is_err()
        );
        drop(batch);
        assert!(durability.pending.lock().unwrap().is_none());
        Ok(())
    }
}
