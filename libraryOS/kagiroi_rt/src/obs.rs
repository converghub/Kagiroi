//! Minimal runtime observation record types.

pub const OBS_EVENT_VERSION_V1: u16 = 1;
pub const OBS_KIND_STATUS: u16 = 1;
pub const OBS_KIND_WAIT: u16 = 2;
pub const OBS_KIND_IPC: u16 = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObsEventV1 {
    pub version: u16,
    pub kind: u16,
    pub errno: i32,
    pub flags: u32,
    pub trace_id: u64,
    pub waitset_bits: u64,
}

impl ObsEventV1 {
    #[inline]
    pub const fn new(kind: u16) -> Self {
        Self {
            version: OBS_EVENT_VERSION_V1,
            kind,
            errno: 0,
            flags: 0,
            trace_id: 0,
            waitset_bits: 0,
        }
    }

    #[inline]
    pub const fn from_status(kind: u16, status: crate::Status) -> Self {
        Self {
            version: OBS_EVENT_VERSION_V1,
            kind,
            errno: status.errno,
            flags: status.flags,
            trace_id: status.trace_id,
            waitset_bits: 0,
        }
    }

    #[inline]
    pub const fn with_waitset(mut self, waitset: crate::waitset::WaitSetFlags) -> Self {
        self.waitset_bits = waitset.bits();
        self
    }
}
