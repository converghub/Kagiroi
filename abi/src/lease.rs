pub const NOTICE_VERSION_V1: u16 = 1;
pub const INFO_VERSION_V1: u16 = 1;
pub const STATS_VERSION_V1: u16 = 1;

pub const LEASE_STATE_ACTIVE: u8 = 0;
pub const LEASE_STATE_REVOKING: u8 = 1;
pub const LEASE_STATE_REVOKED: u8 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeaseNoticeV1 {
    pub version: u16,
    pub state: u8,
    pub flags: u8,
    pub lease_id: u32,
    pub res_id: u32,
    pub provider_pid: u32,
    pub deadline_tick: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeaseInfoV1 {
    pub version: u16,
    pub state: u8,
    pub flags: u8,
    pub lease_id: u32,
    pub res_id: u32,
    pub provider_pid: u32,
    pub consumer_pid: u32,
    pub deadline_tick: u64,
    pub revoked_tick: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeaseStatsV1 {
    pub version: u16,
    pub reserved0: u16,
    pub active: u32,
    pub revoking: u32,
    pub revoked: u32,
    pub reserved1: u32,
    pub now_tick: u64,
}
