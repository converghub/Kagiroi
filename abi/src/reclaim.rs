pub const REQUEST_VERSION_V1: u16 = 1;

pub const PRESSURE_SOFT: u16 = 0;
pub const PRESSURE_HARD: u16 = 1;

pub const RELEASE_FLAG_DIRTY_FLUSHED: u32 = 1 << 0;
pub const RELEASE_FLAG_PINNED: u32 = 1 << 1;

pub const STATUS_DEFER: u32 = 1 << 0;
pub const STATUS_PARTIAL: u32 = 1 << 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExoReclaimRequestV1 {
    pub version: u16,
    pub pressure: u16,
    pub session_id: u32,
    pub target_pages: u32,
    pub deadline_usec: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExoReclaimReleaseV1 {
    pub res_id: u32,
    pub flags: u32,
    pub swap_token: u64,
}
