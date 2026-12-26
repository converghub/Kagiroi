extern crate alloc;

use crate::proc;
use crate::serial_println;
use crate::sync::Mutex;
use abi::namespace::NamespaceId;
use alloc::collections::BTreeMap;
use spin::Lazy;

/// Reserved PID for OrchestratorOS service process.
pub const ORCHESTRATOROS_PID: u32 = 1;
/// Kernel-reserved PID for DisplayOS init task.
pub const DISPLAYOS_PID: u32 = 2;
/// Reserved PID for StorageOS service process.
pub const STORAGEOS_PID: u32 = 3;
/// Reserved PID for NetworkOS service process.
pub const NETWORKOS_PID: u32 = 4;
/// Reserved PID for DiagnosticsOS service process.
pub const DIAGNOSTICSOS_PID: u32 = 5;

pub fn storage_pid() -> Option<u32> {
    let pid = proc::active_pid_for_index(STORAGEOS_PID as usize)?;
    let table = proc::PROC_TABLE.lock();
    let entry = table.get_opt(pid)?;
    if entry.cr3_phys == 0 {
        return None;
    }
    Some(pid)
}

pub fn display_pid() -> Option<u32> {
    proc::active_pid_for_index(DISPLAYOS_PID as usize)
}

/// Kernel keeps only namespace grants and wait-slot registration here. Request
/// identity, completion custody and retry belong to the StorageOS request
/// channel (`storage.request_channel.v1`), so no pending/completion registry
/// exists in Kernel.
#[derive(Default)]
struct StorageRegistry {
    grants: BTreeMap<u32, u32>,
    wait_slots: BTreeMap<u32, WaitResumeSlotInfo>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WaitResumeSlotInfo {
    pub uva: u64,
    pub len: usize,
}

impl StorageRegistry {
    fn new() -> Self {
        Self {
            grants: BTreeMap::new(),
            wait_slots: BTreeMap::new(),
        }
    }

    fn register_wait_slot(&mut self, pid: u32, slot: WaitResumeSlotInfo) {
        self.wait_slots.insert(pid, slot);
    }
}

static STORAGE_REGISTRY: Lazy<Mutex<StorageRegistry>> =
    Lazy::new(|| Mutex::new(StorageRegistry::new()));

#[derive(Debug)]
pub enum GrantError {
    InvalidMask { device_count: usize },
}

#[derive(Debug)]
pub enum AttachError {
    DeviceNotFound,
    InvalidKind,
}

#[derive(Clone, Copy, Debug)]
pub enum StorageDmaRegionKind {
    Queue,
    Data,
}

impl StorageDmaRegionKind {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            0 => Some(Self::Queue),
            1 => Some(Self::Data),
            _ => None,
        }
    }
}

pub fn register_wait_resume_slot(pid: u32, uva: u64, len: usize) {
    STORAGE_REGISTRY
        .lock()
        .register_wait_slot(pid, WaitResumeSlotInfo { uva, len });
    serial_println!(
        "[STORAGE] wait resume slot register pid={} uva=0x{:x} len=0x{:x}",
        pid,
        uva,
        len
    );
}

pub fn grant_namespace_access(ns: NamespaceId, mask: u32) -> Result<(), GrantError> {
    let mut registry = STORAGE_REGISTRY.lock();
    let device_count = 0;
    if mask != 0 {
        return Err(GrantError::InvalidMask { device_count });
    }

    registry.grants.insert(ns.raw(), mask);
    Ok(())
}

pub fn attach_dma_region(
    _device_id: u16,
    _base_pfn: u64,
    _page_count: u64,
    _kind: StorageDmaRegionKind,
) -> Result<(), AttachError> {
    // No exact storage endpoint inventory is registered in Kernel. DMA
    // attachment must therefore fail closed instead of minting device identity
    // from a caller-supplied integer.
    Err(AttachError::DeviceNotFound)
}
