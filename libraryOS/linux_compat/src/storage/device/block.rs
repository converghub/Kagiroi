use super::*;
use libos_common::task::WaitSet;

impl BlockDevice for StorageBlockDevice {
    fn capacity(&self) -> usize {
        self.capacity_bytes
    }

    fn read_into(&self, offset: usize, buf: &mut [u8]) -> bool {
        if offset.saturating_add(buf.len()) > self.capacity_bytes {
            return false;
        }
        if buf.is_empty() {
            return true;
        }
        let _guard = self.lock.lock();
        const RETRY_LIMIT: usize = 24;
        for attempt in 0..=RETRY_LIMIT {
            match self.read_internal(offset, buf) {
                Ok(()) => return true,
                Err(Error::WouldBlock | Error::NotFound | Error::IOError)
                    if attempt < RETRY_LIMIT =>
                {
                    storage_client::wait_guard_force_recover("blockdev_read_retry");
                    let pid = storage_client::storage_pid_cached();
                    if pid != 0 {
                        crate::storage::wait::cooperate_nohang(
                            Some(pid),
                            WaitSet::IPC_STOR | WaitSet::TIMER0,
                        );
                    } else {
                        crate::storage::wait::wait_nohang(WaitSet::IPC_STOR | WaitSet::TIMER0);
                    }
                    continue;
                }
                Err(err) => {
                    let msg = if matches!(err, Error::NotFound | Error::WouldBlock | Error::IOError)
                    {
                        format!(
                            "[FSDBG] blockdev read_into transient offset=0x{:x} len={} err={:?}",
                            offset,
                            buf.len(),
                            err
                        )
                    } else {
                        format!(
                            "[FS][ERR] blockdev read_into failed offset=0x{:x} len={} err={:?}",
                            offset,
                            buf.len(),
                            err
                        )
                    };
                    storage_client::log_fs_line(msg.as_bytes());
                    return false;
                }
            }
        }
        false
    }

    fn write_at(&self, offset: usize, bytes: &[u8]) -> bool {
        if offset.saturating_add(bytes.len()) > self.capacity_bytes {
            return false;
        }
        if bytes.is_empty() {
            return true;
        }
        let _guard = self.lock.lock();
        const RETRY_LIMIT: usize = 24;
        for attempt in 0..=RETRY_LIMIT {
            match self.write_internal(offset, bytes) {
                Ok(()) => return true,
                Err(Error::WouldBlock | Error::NotFound | Error::IOError)
                    if attempt < RETRY_LIMIT =>
                {
                    storage_client::wait_guard_force_recover("blockdev_write_retry");
                    let pid = storage_client::storage_pid_cached();
                    if pid != 0 {
                        crate::storage::wait::cooperate_nohang(
                            Some(pid),
                            WaitSet::IPC_STOR | WaitSet::TIMER0,
                        );
                    } else {
                        crate::storage::wait::wait_nohang(WaitSet::IPC_STOR | WaitSet::TIMER0);
                    }
                    continue;
                }
                Err(err) => {
                    let msg = if matches!(err, Error::NotFound | Error::WouldBlock | Error::IOError)
                    {
                        format!(
                            "[FSDBG] blockdev write_at transient offset=0x{:x} len={} err={:?}",
                            offset,
                            bytes.len(),
                            err
                        )
                    } else {
                        format!(
                            "[FS][ERR] blockdev write_at failed offset=0x{:x} len={} err={:?}",
                            offset,
                            bytes.len(),
                            err
                        )
                    };
                    storage_client::log_fs_line(msg.as_bytes());
                    return false;
                }
            }
        }
        false
    }

    fn clear(&self) {
        let zeros = [0u8; MAX_DMA_BYTES];
        let mut offset = 0usize;
        emit_storage_log("fs_clear_start", |log| {
            log.phase("fs_clear");
            log.namespace(self.namespace.raw());
            log.dec("capacity_bytes", self.capacity_bytes as u64);
        });
        storage_client::log_fs_direct_line(b"[FSDBG] storage_dev clear start");
        let mut chunk_idx = 0usize;
        while offset < self.capacity_bytes {
            chunk_idx = chunk_idx.saturating_add(1);
            let chunk = min(MAX_DMA_BYTES, self.capacity_bytes - offset);
            if chunk_idx <= 4 || chunk_idx.is_power_of_two() {
                let msg = format!(
                    "[FSDBG] storage_dev clear chunk idx={} offset=0x{:x} len={}",
                    chunk_idx, offset, chunk
                );
                storage_client::log_fs_direct_line(msg.as_bytes());
            }
            if !self.write_at(offset, &zeros[..chunk]) {
                let msg = format!(
                    "[FSDBG] storage_dev clear chunk err idx={} offset=0x{:x} len={}",
                    chunk_idx, offset, chunk
                );
                storage_client::log_fs_direct_line(msg.as_bytes());
                break;
            }
            offset += chunk;
        }
        let msg = format!(
            "[FSDBG] storage_dev clear done chunks={} total_bytes={}",
            chunk_idx, offset
        );
        storage_client::log_fs_direct_line(msg.as_bytes());
        emit_storage_log("fs_clear_done", |log| {
            log.phase("fs_clear");
            log.namespace(self.namespace.raw());
            log.dec("chunks", chunk_idx as u64);
            log.dec("cleared_bytes", offset as u64);
        });
    }

    fn attach_dma_region(&self, _region: &libos_common::dma::DmaRegion) -> Result<()> {
        Ok(())
    }
}

pub const DEFAULT_STORAGE_CAPACITY: usize = 4 * 1024 * 1024;
static GLOBAL_MOUNTED: AtomicBool = AtomicBool::new(false);

pub fn mount_global_logfs(namespace: NamespaceId, capacity_bytes: usize) -> Result<bool> {
    if GLOBAL_MOUNTED.load(AtomicOrdering::Acquire) {
        return Ok(false);
    }
    serial_println!(
        "[FSDBG] mount_global_logfs enter ns=0x{:x} cap_bytes={}",
        namespace.raw(),
        capacity_bytes
    );
    // Note:
    // - We intentionally avoid a "stub mount" here. RemoteOps/DisplayOS/OrC importer rely on a
    //   shared, storage-backed global_fs for cross-process coordination (fs_put/import.queue/etc).
    // - When `logfs-replay` is disabled, CowFS mounts lazily (no eager replay/format). It will
    //   replay on first access once it observes an on-disk seq, and a fresh disk will be initialized
    //   by the first commit (seq starts from 1).
    let device = StorageBlockDevice::new(namespace, capacity_bytes, DEFAULT_DEVICE_MASK)?;
    libos_common::fs::init_global_fs_with_device(Box::new(device));
    GLOBAL_MOUNTED.store(true, AtomicOrdering::Release);
    serial_println!(
        "[FSDBG] mount_global_logfs complete ns=0x{:x} mounted=1",
        namespace.raw()
    );
    Ok(true)
}

pub fn unmount_global_logfs() -> Result<bool> {
    if !GLOBAL_MOUNTED.swap(false, AtomicOrdering::AcqRel) {
        return Ok(false);
    }
    libos_common::fs::reset_global_fs_to_default();
    serial_println!("[FSDBG] unmount_global_logfs complete mounted=0");
    Ok(true)
}

pub fn is_global_logfs_mounted() -> bool {
    GLOBAL_MOUNTED.load(AtomicOrdering::Acquire)
}

pub(crate) fn align_up(value: usize, align: usize) -> usize {
    (value + (align - 1)) & !(align - 1)
}
