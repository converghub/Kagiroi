use core::fmt;

pub const BOOTCHK_MASK_SPEC: u32 = 1 << 0;
pub const BOOTCHK_MASK_DMA: u32 = 1 << 1;
pub const BOOTCHK_MASK_RING: u32 = 1 << 2;
pub const BOOTCHK_MASK_LIBOS: u32 = 1 << 3;
pub const BOOTCHK_MASK_RUNTIME: u32 = 1 << 4;

pub struct BootchkOk<'a> {
    pub phase: &'a str,
    pub mask: u32,
}

impl fmt::Display for BootchkOk<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[BOOTCHK] phase={} result=ok mask=0x{:08x}",
            self.phase, self.mask
        )
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BootchkRingMeta {
    pub base_uva: u64,
    pub base_kva: u64,
    pub magic: u64,
    pub version: u32,
    pub entry_count: u32,
    pub stride: u32,
    pub head: u32,
    pub tail: u32,
    pub seq: u64,
    pub latch: u32,
    pub canary_hdr: u64,
    pub canary_tail: u64,
    pub owner_pid: u32,
    pub expected_magic: u64,
    pub expected_version: u32,
    pub expected_count: u32,
    pub expected_stride: u32,
    pub head_status: u32,
    pub tail_status: u32,
}

pub struct BootchkRingError<'a> {
    pub id: &'a str,
    pub reason: &'a str,
    pub meta: BootchkRingMeta,
}

impl fmt::Display for BootchkRingError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let m = self.meta;
        write!(
            f,
            "[BOOTCHK][ERROR] class=RING id={} reason={} base_uva=0x{:x} base_kva=0x{:x} magic=0x{:x} version={} entry_count={} stride={} head={} tail={} seq={} latch={} canary_hdr=0x{:x} canary_tail=0x{:x} owner_pid={} expected_magic=0x{:x} expected_version={} expected_count={} expected_stride={} head_status={} tail_status={}",
            self.id,
            self.reason,
            m.base_uva,
            m.base_kva,
            m.magic,
            m.version,
            m.entry_count,
            m.stride,
            m.head,
            m.tail,
            m.seq,
            m.latch,
            m.canary_hdr,
            m.canary_tail,
            m.owner_pid,
            m.expected_magic,
            m.expected_version,
            m.expected_count,
            m.expected_stride,
            m.head_status,
            m.tail_status
        )
    }
}

pub struct BootchkDmaError<'a> {
    pub id: &'a str,
    pub reason: &'a str,
    pub pid: u32,
    pub pool: u32,
    pub iova: u64,
    pub pfn: u64,
    pub pages: u64,
    pub iommu_backend: &'a str,
    pub map_count: u32,
    pub expected_start: u64,
    pub expected_end: u64,
}

impl fmt::Display for BootchkDmaError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[BOOTCHK][ERROR] class=DMA id={} reason={} pid={} pool={} iova=0x{:x} pfn=0x{:x} pages={} iommu_backend={} map_count={} expected_range=0x{:x}-0x{:x}",
            self.id,
            self.reason,
            self.pid,
            self.pool,
            self.iova,
            self.pfn,
            self.pages,
            self.iommu_backend,
            self.map_count,
            self.expected_start,
            self.expected_end
        )
    }
}

pub struct BootchkQueueError<'a> {
    pub id: &'a str,
    pub reason: &'a str,
    pub device: &'a str,
    pub qidx: u16,
    pub size: u16,
    pub avail: u16,
    pub used: u16,
    pub last_avail: u16,
    pub last_used: u16,
    pub ring_pfn: u64,
}

impl fmt::Display for BootchkQueueError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[BOOTCHK][ERROR] class=QUEUE id={} reason={} device={} qidx={} size={} avail={} used={} last_avail={} last_used={} ring_pfn=0x{:x}",
            self.id,
            self.reason,
            self.device,
            self.qidx,
            self.size,
            self.avail,
            self.used,
            self.last_avail,
            self.last_used,
            self.ring_pfn
        )
    }
}

pub struct BootchkSpecError<'a> {
    pub id: &'a str,
    pub reason: &'a str,
    pub expected_hash: &'a str,
    pub got_hash: &'a str,
    pub fw_cfg_present: bool,
}

impl fmt::Display for BootchkSpecError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[BOOTCHK][ERROR] class=SPEC id={} reason={} expected_hash={} got_hash={} fw_cfg_present={}",
            self.id, self.reason, self.expected_hash, self.got_hash, self.fw_cfg_present as u8
        )
    }
}
