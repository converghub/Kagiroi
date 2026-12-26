pub(crate) const STORAGE_QUEUE_ALIAS_BASE: usize = 0x1800_0000_0000;

#[inline(always)]
pub(crate) fn storage_queue_alias_flags_ok(flags: u64) -> bool {
    const PTE_PRESENT: u64 = 1 << 0;
    const PTE_WRITE: u64 = 1 << 1;
    const PTE_USER: u64 = 1 << 2;
    let required = PTE_PRESENT | PTE_WRITE | PTE_USER;
    (flags & required) == required
}
