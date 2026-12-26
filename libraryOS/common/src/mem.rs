use bitflags::bitflags;

bitflags! {
    /// Memory protection flags for mmap/munmap interface.
    pub struct MmapProt: u32 {
        const READ = 0x1;
        const WRITE = 0x2;
        const EXEC = 0x4;
    }
}

bitflags! {
    /// Mapping behaviour flags mirroring POSIX/Linux values used by the ABI.
    pub struct MmapFlags: u32 {
        const SHARED = 0x01;
        const PRIVATE = 0x02;
        const FIXED = 0x10;
        const ANONYMOUS = 0x20;
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MemPressure {
    pub level: u16,
    pub target_pages: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ReclaimStats {
    pub released_pages: u32,
    pub swapped_pages: u32,
}

impl MmapProt {
    #[inline(always)]
    pub const fn to_raw(self) -> i32 {
        self.bits() as i32
    }
}

impl MmapFlags {
    #[inline(always)]
    pub const fn to_raw(self) -> i32 {
        self.bits() as i32
    }
}
