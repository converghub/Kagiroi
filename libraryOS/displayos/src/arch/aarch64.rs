pub(crate) const STORAGE_QUEUE_ALIAS_BASE: usize = 0x0000_0003_1C00_0000;

#[inline(always)]
pub(crate) fn storage_queue_alias_flags_ok(flags: u64) -> bool {
    const PTE_TYPE_MASK: u64 = 0b11;
    const PTE_TYPE_PAGE: u64 = 0b11;
    const PTE_AP_MASK: u64 = 0b11 << 6;
    const PTE_AP_USER_RW: u64 = 0b01 << 6;
    let type_ok = (flags & PTE_TYPE_MASK) == PTE_TYPE_PAGE;
    let perm_ok = (flags & PTE_AP_MASK) == PTE_AP_USER_RW;
    type_ok && perm_ok
}
