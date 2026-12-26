extern crate alloc;

use abi::swap::SWAP_NAMESPACE;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;
use compat_rt::{
    storage_client,
    storage_dev::{DEFAULT_STORAGE_CAPACITY, StorageBlockDevice},
};
use core::convert::TryInto;
use core::sync::atomic::{AtomicU64, Ordering};
use kagiroi_compat_rt as compat_rt;
use libos_common::{Error as LibError, fs::BlockDevice};
use spin::Mutex;

const SWAP_DEVICE_MASK: u32 = 0x1;
const SWAP_PAGE_SIZE: usize = 4096;
pub const PAGE_SIZE: usize = SWAP_PAGE_SIZE;

#[derive(Clone)]
enum SwapRecord {
    Device { offset: u64, len: u64 },
    Memory { data: Vec<u8> },
}

enum SwapBackend {
    Storage(StorageBlockDevice),
    Memory,
}

struct SwapManager {
    backend: SwapBackend,
    next_offset: u64,
    records: BTreeMap<u64, SwapRecord>,
    storage_probe_failures: u32,
}

impl SwapManager {
    fn new() -> Result<Self, LibError> {
        match StorageBlockDevice::new(SWAP_NAMESPACE, DEFAULT_STORAGE_CAPACITY, SWAP_DEVICE_MASK) {
            Ok(device) => {
                storage_client::log_fs_line(b"[FSDBG] swap_mgr backend=storage (init)");
                crate::serial_println!("[FS] swap_mgr backend storage");
                Ok(Self {
                    backend: SwapBackend::Storage(device),
                    next_offset: 0,
                    records: BTreeMap::new(),
                    storage_probe_failures: 0,
                })
            }
            Err(LibError::InvalidArgument) | Err(LibError::NotFound) => Ok(Self {
                backend: SwapBackend::Memory,
                next_offset: 0,
                records: BTreeMap::new(),
                storage_probe_failures: 0,
            }),
            Err(err) => Err(err),
        }
    }

    fn maybe_promote_storage(&mut self) {
        let SwapBackend::Memory = self.backend else {
            return;
        };
        match StorageBlockDevice::new(SWAP_NAMESPACE, DEFAULT_STORAGE_CAPACITY, SWAP_DEVICE_MASK) {
            Ok(device) => {
                self.backend = SwapBackend::Storage(device);
                self.storage_probe_failures = 0;
                storage_client::log_fs_line(
                    b"[FSDBG] swap_mgr promoted backend=storage (storage-first)",
                );
                crate::serial_println!("[FS] swap_mgr backend storage");
            }
            Err(LibError::InvalidArgument) | Err(LibError::NotFound) => {
                self.storage_probe_failures = self.storage_probe_failures.saturating_add(1);
                let n = self.storage_probe_failures;
                if n == 1 || n.is_power_of_two() {
                    storage_client::log_fs_line(
                        b"[FSDBG] swap_mgr storage promote pending (namespace/device missing)",
                    );
                }
            }
            Err(err) => {
                self.storage_probe_failures = self.storage_probe_failures.saturating_add(1);
                let n = self.storage_probe_failures;
                if n == 1 || n.is_power_of_two() {
                    storage_client::log_fs_line(
                        format!("[FSDBG] swap_mgr storage promote err={:?}", err).as_bytes(),
                    );
                }
            }
        }
    }

    fn write_page(&mut self, token: u64, data: &[u8]) -> Result<u64, LibError> {
        storage_client::log_fs_line(b"swap_mgr write_page entering");
        if data.len() != SWAP_PAGE_SIZE {
            return Err(LibError::InvalidArgument);
        }
        self.maybe_promote_storage();
        let offset = self.next_offset;
        match &mut self.backend {
            SwapBackend::Storage(device) => {
                if (self.next_offset as usize) + SWAP_PAGE_SIZE > device.capacity() {
                    return Err(LibError::IOError);
                }
                let write_offset = self.next_offset as usize;
                storage_client::log_fs_line(
                    format!(
                        "[FSDBG] swap_mgr write_page storage dispatch token=0x{:016x} offset=0x{:x} len={}",
                        token, offset, data.len()
                    )
                    .as_bytes(),
                );
                device
                    .write_at(write_offset, data)
                    .then_some(())
                    .ok_or(LibError::IOError)?;
                storage_client::log_fs_line(
                    format!(
                        "[FSDBG] swap_mgr write_page storage ok token=0x{:016x} offset=0x{:x}",
                        token, offset
                    )
                    .as_bytes(),
                );
                crate::serial_println!(
                    "[FS] swap_mgr write_page storage ok token=0x{:016x} offset=0x{:x}",
                    token,
                    offset
                );
                storage_client::log_fs_line(
                    format!(
                        "[FSDBG] swap_mgr write_page storage commit token=0x{:016x} offset=0x{:x}",
                        token, offset
                    )
                    .as_bytes(),
                );
                self.records.insert(
                    token,
                    SwapRecord::Device {
                        offset,
                        len: data.len() as u64,
                    },
                );
            }
            SwapBackend::Memory => {
                storage_client::log_fs_line(
                    format!(
                        "[FSDBG] swap_mgr write_page memory fallback token=0x{:016x}",
                        token
                    )
                    .as_bytes(),
                );
                storage_client::log_fs_line(
                    format!(
                        "[FSDBG] swap_mgr write_page memory fallback token=0x{:016x} len={}",
                        token,
                        data.len()
                    )
                    .as_bytes(),
                );
                self.records.insert(
                    token,
                    SwapRecord::Memory {
                        data: data.to_vec(),
                    },
                );
            }
        }
        self.next_offset = self.next_offset.saturating_add(SWAP_PAGE_SIZE as u64);
        Ok(offset)
    }

    fn read_page(&mut self, token: u64) -> Result<Vec<u8>, LibError> {
        storage_client::log_fs_line(b"swap_mgr read_page begin");
        let record = self.records.get(&token).ok_or(LibError::NotFound)?.clone();
        self.maybe_promote_storage();
        match (&mut self.backend, record) {
            (SwapBackend::Storage(device), SwapRecord::Device { offset, len }) => {
                let len: usize = len.try_into().map_err(|_| LibError::InvalidArgument)?;
                let mut buf = vec![0u8; len];
                let offset_usize: usize =
                    offset.try_into().map_err(|_| LibError::InvalidArgument)?;
                storage_client::log_fs_line(
                    format!(
                        "[FSDBG] swap_mgr read_page storage start token=0x{:016x} offset=0x{:x} len={}",
                        token, offset, len
                    )
                    .as_bytes(),
                );
                storage_client::log_fs_line(
                    format!(
                        "[FSDBG] swap_mgr read_page storage start token=0x{:016x} offset=0x{:x} len={}",
                        token, offset, len
                    )
                    .as_bytes(),
                );
                if !device.read_into(offset_usize, &mut buf) {
                    storage_client::log_fs_line(b"swap_mgr read_page device read failure");
                    storage_client::log_fs_line(
                        format!(
                            "[FSDBG] swap_mgr read_page storage device read failure token=0x{:016x}",
                            token
                        )
                        .as_bytes(),
                    );
                    return Err(LibError::IOError);
                }
                storage_client::log_fs_line(
                    format!(
                        "[FSDBG] swap_mgr read_page storage ok token=0x{:016x} len={}",
                        token, len
                    )
                    .as_bytes(),
                );
                crate::serial_println!(
                    "[FS] swap_mgr read_page storage ok token=0x{:016x} len={}",
                    token,
                    len
                );
                storage_client::log_fs_line(
                    format!(
                        "[FSDBG] swap_mgr read_page storage ok token=0x{:016x} len={}",
                        token, len
                    )
                    .as_bytes(),
                );
                Ok(buf)
            }
            (_, SwapRecord::Memory { data }) => Ok(data),
            _ => Err(LibError::InvalidArgument),
        }
    }
}

static SWAP_MANAGER: Mutex<Option<SwapManager>> = Mutex::new(None);
static SWAP_INIT_COUNT: AtomicU64 = AtomicU64::new(0);

fn with_manager<F, R>(f: F) -> Result<R, LibError>
where
    F: FnOnce(&mut SwapManager) -> Result<R, LibError>,
{
    let mut guard = SWAP_MANAGER.lock();
    if guard.is_none() {
        let manager = SwapManager::new()?;
        SWAP_INIT_COUNT.fetch_add(1, Ordering::Relaxed);
        *guard = Some(manager);
    }
    let mgr = guard.as_mut().unwrap();
    f(mgr)
}

pub fn namespace_id() -> abi::namespace::NamespaceId {
    SWAP_NAMESPACE
}

pub fn reserve_token() -> u64 {
    storage_client::reserve_swap_token()
}

pub fn write_page(token: u64, data: &[u8], dirty: bool, pfn: u32) -> Result<u64, LibError> {
    let offset = with_manager(|mgr| mgr.write_page(token, data))?;
    storage_client::record_swap_entry(token, pfn, dirty, offset);
    storage_client::log_fs_line(
        format!(
            "[FSDBG] swap ledger record token=0x{:016x} pfn=0x{:x} dirty={} offset=0x{:x}",
            token, pfn, dirty as u8, offset
        )
        .as_bytes(),
    );
    Ok(offset)
}

pub fn read_page(token: u64) -> Result<Vec<u8>, LibError> {
    let result = with_manager(|mgr| mgr.read_page(token));
    if let Ok(ref buf) = result {
        storage_client::log_fs_line(
            format!(
                "[FSDBG] swap_mgr read_page result token=0x{:016x} len={}",
                token,
                buf.len()
            )
            .as_bytes(),
        );
    } else if let Err(err) = result.as_ref() {
        storage_client::log_fs_line(
            format!(
                "[FSDBG] swap_mgr read_page err token=0x{:016x} err={:?}",
                token, err
            )
            .as_bytes(),
        );
    }
    result
}

pub fn stats() -> (u64, usize) {
    let guard = SWAP_MANAGER.lock();
    if let Some(mgr) = guard.as_ref() {
        (mgr.next_offset, mgr.records.len())
    } else {
        (0, 0)
    }
}

pub fn reset_for_recovery(reason: &'static str) {
    let mut guard = SWAP_MANAGER.lock();
    let prev_records = guard.as_ref().map(|mgr| mgr.records.len()).unwrap_or(0);
    *guard = None;
    storage_client::clear_swap_ledger(reason);
    storage_client::log_fs_line(
        format!(
            "[FSDBG] swap_mgr reset reason={} prev_records={}",
            reason, prev_records
        )
        .as_bytes(),
    );
    crate::serial_println!(
        "[FS] swap_mgr reset reason={} prev_records={}",
        reason,
        prev_records
    );
}
