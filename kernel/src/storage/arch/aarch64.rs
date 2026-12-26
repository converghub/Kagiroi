extern crate alloc;

use crate::proc;
use crate::sync::Mutex;
use abi::namespace::NamespaceId;
use alloc::collections::BTreeMap;
use spin::Lazy;

pub const ORCHESTRATOROS_PID: u32 = 1;
pub const DISPLAYOS_PID: u32 = 2;
pub const STORAGEOS_PID: u32 = 3;
pub const NETWORKOS_PID: u32 = 4;
pub const DIAGNOSTICSOS_PID: u32 = 5;

#[derive(Clone, Copy, Debug, Default)]
pub struct WaitResumeSlotInfo {
    pub uva: u64,
    pub len: usize,
}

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

#[derive(Default)]
struct StorageRegistry {
    grants: BTreeMap<u32, u32>,
    wait_slots: BTreeMap<u32, WaitResumeSlotInfo>,
}

impl StorageRegistry {
    fn new() -> Self {
        Self {
            grants: BTreeMap::new(),
            wait_slots: BTreeMap::new(),
        }
    }
}

static STORAGE_REGISTRY: Lazy<Mutex<StorageRegistry>> =
    Lazy::new(|| Mutex::new(StorageRegistry::new()));

pub fn storage_pid() -> Option<u32> {
    let pid = proc::active_pid_for_index(STORAGEOS_PID as usize)?;
    let table = proc::PROC_TABLE.lock();
    let entry = table.get_opt(pid)?;
    (entry.cr3_phys != 0).then_some(pid)
}

pub fn grant_namespace_access(
    namespace_id: NamespaceId,
    device_mask: u32,
) -> Result<(), GrantError> {
    let device_count = storage_device_count();
    if device_mask != 0 {
        return Err(GrantError::InvalidMask { device_count });
    }
    let mut registry = STORAGE_REGISTRY.lock();
    registry.grants.insert(namespace_id.raw(), device_mask);
    Ok(())
}

pub fn storage_device_count() -> usize {
    // Discovery and endpoint placement are libOS policy. Until an explicit,
    // exact device inventory is bound, Kernel exposes no storage endpoint.
    0
}

pub fn fs_namespace_for(pid: u32) -> NamespaceId {
    let binding = crate::namespace::binding_or_unbound(pid);
    binding.fs
}

pub fn attach_dma_region(
    _device_id: u16,
    _base_pfn: u64,
    _page_count: u64,
    _kind: StorageDmaRegionKind,
) -> Result<(), AttachError> {
    // A DMA region cannot establish the device identity it purports to bind.
    // Exact inventory registration must precede any future attach mechanism.
    Err(AttachError::DeviceNotFound)
}

pub fn register_wait_resume_slot(pid: u32, uva: u64, len: usize) {
    STORAGE_REGISTRY
        .lock()
        .wait_slots
        .insert(pid, WaitResumeSlotInfo { uva, len });
}
