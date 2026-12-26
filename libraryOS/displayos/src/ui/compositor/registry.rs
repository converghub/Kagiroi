extern crate alloc;

use crate::util::sync::Mutex;
use alloc::vec::Vec;

use libos_common::cap::Capability;

pub type SurfaceId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceState {
    Allocated,
    Registered,
    Ready,
    Active,
    Suspended,
    Teardown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceFormat {
    Xrgb8888,
}

bitflags::bitflags! {
    #[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SurfaceFlags: u16 {
        const READONLY = 1 << 0;
        const SECURE = 1 << 1;
        const CURSOR = 1 << 2;
        const PRIMARY = 1 << 3;
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct InputRingInfo {
    pub ring_uva: usize,
    pub capacity: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct SurfaceInfo {
    pub id: SurfaceId,
    pub win_id: u16,
    pub owner_pid: u32,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub format: SurfaceFormat,
    pub flags: SurfaceFlags,
    pub state: SurfaceState,
    pub buffer_cap: Option<Capability>,
    pub fence_last: u32,
    pub input: Option<InputRingInfo>,
}

impl SurfaceInfo {
    pub fn is_primary(&self) -> bool {
        self.flags.contains(SurfaceFlags::PRIMARY)
    }
}

const MAX_SURFACES: usize = 8;
pub const SURFACE_REGISTRY_REJECTED_ID: SurfaceId = SurfaceId::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceRegistryTelemetry {
    pub capacity: usize,
    pub occupied: usize,
    pub rejected_insertions: u32,
}

impl SurfaceRegistryTelemetry {
    pub fn saturated(&self) -> bool {
        self.occupied >= self.capacity
    }
}

#[derive(Default)]
struct SurfaceRegistry {
    entries: [Option<SurfaceInfo>; MAX_SURFACES],
    rejected_insertions: u32,
}

impl SurfaceRegistry {
    fn upsert(&mut self, info: SurfaceInfo) -> SurfaceId {
        // Use win_id as stable id to simplify focus mapping.
        let id = info.win_id as SurfaceId;
        if let Some(slot) = self
            .entries
            .iter_mut()
            .find(|e| e.is_some_and(|v| v.id == id))
        {
            *slot = Some(info);
            return id;
        }
        if let Some(slot) = self.entries.iter_mut().find(|e| e.is_none()) {
            *slot = Some(info);
            return id;
        }
        self.rejected_insertions = self.rejected_insertions.saturating_add(1);
        SURFACE_REGISTRY_REJECTED_ID
    }

    fn get_by_win(&self, win_id: u16) -> Option<SurfaceInfo> {
        let id = win_id as SurfaceId;
        self.entries.iter().filter_map(|e| *e).find(|v| v.id == id)
    }
}

static REGISTRY: Mutex<SurfaceRegistry> = Mutex::new(SurfaceRegistry {
    entries: [None; MAX_SURFACES],
    rejected_insertions: 0,
});

pub fn register_surface(mut info: SurfaceInfo) -> SurfaceId {
    if info.id == 0 {
        info.id = info.win_id as SurfaceId;
    }
    let mut reg = REGISTRY.lock();
    reg.upsert(info)
}

pub fn surface_snapshot(win_id: u16) -> Option<SurfaceInfo> {
    let reg = REGISTRY.lock();
    reg.get_by_win(win_id)
}

pub(crate) fn update_surface_fence(win_id: u16, value: u32) -> bool {
    let mut reg = REGISTRY.lock();
    if let Some(info) = reg.get_by_win(win_id) {
        let mut next = info;
        let advanced = value.wrapping_sub(next.fence_last) != 0;
        next.fence_last = value;
        reg.upsert(next);
        return advanced;
    }
    false
}

pub fn list_surfaces() -> Vec<SurfaceInfo> {
    let reg = REGISTRY.lock();
    reg.entries.iter().filter_map(|e| *e).collect()
}

pub fn surface_registry_telemetry() -> SurfaceRegistryTelemetry {
    let reg = REGISTRY.lock();
    SurfaceRegistryTelemetry {
        capacity: MAX_SURFACES,
        occupied: reg.entries.iter().filter(|e| e.is_some()).count(),
        rejected_insertions: reg.rejected_insertions,
    }
}

pub fn surface_registry_rejections() -> u32 {
    surface_registry_telemetry().rejected_insertions
}
