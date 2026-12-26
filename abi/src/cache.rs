#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheMaintOp {
    Flush = 1,
    Invalidate = 2,
    FlushInvalidate = 3,
}

pub const CACHE_MAINT_FLUSH: u32 = CacheMaintOp::Flush as u32;
pub const CACHE_MAINT_INVALIDATE: u32 = CacheMaintOp::Invalidate as u32;
pub const CACHE_MAINT_FLUSH_INVALIDATE: u32 = CacheMaintOp::FlushInvalidate as u32;

impl CacheMaintOp {
    #[inline(always)]
    pub const fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            CACHE_MAINT_FLUSH => Some(CacheMaintOp::Flush),
            CACHE_MAINT_INVALIDATE => Some(CacheMaintOp::Invalidate),
            CACHE_MAINT_FLUSH_INVALIDATE => Some(CacheMaintOp::FlushInvalidate),
            _ => None,
        }
    }
}
