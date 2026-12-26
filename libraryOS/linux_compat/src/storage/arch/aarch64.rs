extern crate alloc;

use abi::storage::StorageQueueHeader;
use libos_common::cap::Perm;

pub(crate) const QUEUE_BASE_UVA: usize = 0x0000_0003_1C00_0000;

#[inline(always)]
pub(crate) fn queue_perm() -> Perm {
    Perm::R | Perm::W
}

#[inline(always)]
pub(crate) fn log_header_after_init(header: &StorageQueueHeader) {
    let msg = alloc::format!(
        "[FSDBG] storage shm header after init magic=0x{:08x} version={} entries={} stride={}",
        header.magic,
        header.version,
        header.entry_count,
        header.entry_stride
    );
    crate::storage_client::log_serial_unchecked(&[msg.as_bytes()]);
}

#[inline(always)]
pub(crate) unsafe fn flush_cache_range(_: *const u8, _: usize) {}
