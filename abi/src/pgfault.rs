pub const PGFAULT_CONFIG_VERSION_V1: u32 = 1;

pub const PGFAULT_FLAG_NONE: u32 = 0;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExoPgfaultConfigV1 {
    pub version: u32,
    pub flags: u32,
    pub handler: u64,
    pub stack_top: u64,
    pub reserved: [u64; 2],
}
