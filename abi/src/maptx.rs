pub const MAPTX_VERSION_V1: u32 = 1;
pub const MAPTX_VERSION_V2: u32 = 2;
pub const MAPTX_RESULT_VERSION_V1: u32 = 1;
pub const MEMORY_TIER_PROFILE_VERSION_V1: u32 = 1;
pub const MEMORY_ACCESS_OBSERVATION_VERSION_V1: u32 = 1;
pub const MEMORY_COMPRESSION_RECEIPT_VERSION_V1: u32 = 1;
pub const MAPTX_MIGRATION_WITNESS_VERSION_V1: u32 = 1;

pub const MAPTX_OP_MAP: u16 = 1;
pub const MAPTX_OP_UNMAP: u16 = 2;

pub const MAPTX_FAILED_INDEX_NONE: u32 = 0xFFFF_FFFF;
pub const MAPTX_V2_FLAG_ROLLBACK_ON_ERROR: u32 = 1 << 0;
pub const MAPTX_V2_FLAG_RANGE_TLB_INVALIDATION: u32 = 1 << 1;
pub const MAPTX_V2_REQUIRED_FLAGS: u32 =
    MAPTX_V2_FLAG_ROLLBACK_ON_ERROR | MAPTX_V2_FLAG_RANGE_TLB_INVALIDATION;
pub const MAPTX_V2_TLB_SCOPE_ASID_RANGE: u16 = 1;
pub const MAPTX_V2_PAGE_SIZE: u64 = 4096;
pub const MAPTX_V2_MAX_PFN: u64 = (1u64 << 52) - 1;

pub const MEMORY_TIER_M0_HOT_DRAM: u16 = 0;
pub const MEMORY_TIER_M1_WARM_DRAM: u16 = 1;
pub const MEMORY_TIER_M2_COMPRESSED_RAM: u16 = 2;
pub const MEMORY_TIER_M3_LOCAL_SWAP: u16 = 3;
pub const MEMORY_TIER_M4_REMOTE_CXL: u16 = 4;

pub const MEMORY_BACKEND_KIND_LOCAL_DRAM: u16 = 1;
pub const MEMORY_BACKEND_KIND_COMPRESSED_RAM: u16 = 2;
pub const MEMORY_BACKEND_KIND_LOCAL_NVME: u16 = 3;
pub const MEMORY_BACKEND_KIND_REMOTE_CXL: u16 = 4;

pub const MEMORY_PLACEMENT_AUTHORITY_MEMORYOS: u16 = 1;
pub const MEMORY_PLACEMENT_AUTHORITY_KERNEL_FORBIDDEN: u16 = 0xFFFF;

pub const MEMORY_COMPRESS_ALGO_LZ4_CLASS: u16 = 1;
pub const MEMORY_COMPRESS_ALGO_ZSTD_CLASS: u16 = 2;

pub const MAPTX_MIGRATION_FLAG_TRACE_BOUND: u32 = 1 << 0;
pub const MAPTX_MIGRATION_FLAG_COMPRESSED: u32 = 1 << 1;
pub const MAPTX_MIGRATION_FLAG_REMOTE_BACKEND: u32 = 1 << 2;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapTxRejectReasonV1 {
    Ok = 0,
    Invalid = 1,
    Misaligned = 2,
    OutOfRange = 3,
    NotSorted = 4,
    Overlap = 5,
    Sealed = 6,
    InvalidCap = 7,
    FrameNotOwned = 8,
    PermEscalation = 9,
    Busy = 10,
    HugePage = 11,
    Unsupported = 12,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapTxHeaderV1 {
    pub version: u32,
    pub flags: u32,
    pub op_count: u32,
    pub reserved0: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapTxOpV1 {
    pub kind: u16,
    pub flags: u16,
    pub perm: u32,
    pub vaddr: u64,
    // embedded Capability (wire)
    pub cap_res_id: u32,
    pub cap_rights: u32,
    pub cap_mac: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapTxResultV1 {
    pub version: u32,
    pub flags: u32,
    pub failed_index: u32,
    pub reason: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapTxHeaderV2 {
    pub version: u32,
    pub flags: u32,
    pub op_count: u32,
    pub asid: u32,
    pub trace_id: [u8; 16],
    pub reserved0: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapTxRangeOpV2 {
    pub kind: u16,
    pub flags: u16,
    pub perm: u32,
    pub vaddr: u64,
    pub page_count: u32,
    pub tlb_scope: u16,
    pub reserved0: u16,
    pub pfn: u64,
    pub cap_res_id: u32,
    pub cap_rights: u32,
    pub cap_mac: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryTierProfileV1 {
    pub version: u32,
    pub tier: u16,
    pub backend_kind: u16,
    pub latency_ns: u32,
    pub bandwidth_mb_s: u32,
    pub capacity_pages: u64,
    pub used_pages: u64,
    pub flags: u32,
    pub authority: u16,
    pub reserved0: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryAccessObservationV1 {
    pub version: u32,
    pub flags: u32,
    pub vaddr: u64,
    pub page_count: u32,
    pub dirty_pages: u32,
    pub read_count: u64,
    pub write_count: u64,
    pub fault_count: u64,
    pub last_access_tick: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryCompressionReceiptV1 {
    pub version: u32,
    pub algorithm: u16,
    pub flags: u16,
    pub input_pages: u32,
    pub output_bytes: u32,
    pub source_digest: [u8; 32],
    pub compressed_digest: [u8; 32],
    pub proof_id: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapTxMigrationWitnessV1 {
    pub version: u32,
    pub flags: u32,
    pub source_tier: u16,
    pub target_tier: u16,
    pub source_backend_kind: u16,
    pub target_backend_kind: u16,
    pub page_count: u32,
    pub reserved0: u32,
    pub migration_id: u64,
    pub trace_id: u64,
    pub maptx_hash: [u8; 32],
    pub profile_digest: [u8; 32],
    pub compression_digest: [u8; 32],
}
