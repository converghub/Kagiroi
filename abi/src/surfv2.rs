// Syscall numbers are tentatively reserved; kernel may return -ENOSYS initially.
pub const SYS_MEMOBJ_CREATE: usize = 540;
pub const SYS_MEMOBJ_IMPORT: usize = 541;
pub const SYS_MEMOBJ_MAP: usize = 542;
pub const SYS_MEMOBJ_UNMAP: usize = 543;
pub const SYS_MEMOBJ_RELEASE: usize = 544;

// Control Page v2
pub const CTRL_MAGIC: u32 = 0x5348_4D53; // 'SHMS'
pub const CTRL_VER_V2: u16 = 2;
#[repr(C)]
#[derive(Copy, Clone)]
pub struct CtrlPageV2 {
    pub magic: u32,
    pub version: u16,
    pub flags: u16,
    pub w: i32,
    pub h: i32,
    pub stride: i32,
    pub depth: u16,
    pub fmt: u16,
    pub front_idx: u8,
    pub back_idx: u8,
    pub fence_id: u32,
    pub dest_uva: u64, // ARGB8888 surface UVA (front/back are offsets)
    pub dmg_ring_uva: u64,
    pub dmg_ring_len: u32,
    pub ready: u32,
}

// Damage Ring (rect records)
pub const DMG_MAGIC: u32 = 0x444D_4752; // 'DMGR'
#[repr(C)]
#[derive(Copy, Clone)]
pub struct DamageRingHdr {
    pub magic: u32,
    pub ver: u16,
    pub flags: u16,
    pub size: u32,
    pub prod: u32,
    pub cons: u32,
}

// SURF writer config page (v0): client reads to locate control/damage pages.
pub const WRITER_CFG_MAGIC: u32 = 0x5357_5231; // 'SWR1'
pub const WRITER_CFG_VER_V1: u16 = 1;
pub const WRITER_CFG_VER_V2: u16 = 2;
#[repr(C)]
#[derive(Copy, Clone)]
pub struct WriterConfigV1 {
    pub magic: u32,
    pub version: u16,
    pub flags: u16,
    pub win_id: u16,
    pub reserved0: u16,
    pub ctrl_uva: u64,
    pub ctrl2_uva: u64,
    pub dmg_hdr_uva: u64,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct WriterConfigV2 {
    pub magic: u32,
    pub version: u16,
    pub flags: u16,
    pub win_id: u16,
    pub reserved0: u16,
    pub ctrl_uva: u64,
    pub ctrl2_uva: u64,
    pub dmg_hdr_uva: u64,
    pub input_ring_uva: u64,
}
